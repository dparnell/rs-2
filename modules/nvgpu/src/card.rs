//! A card with GSP-RM running, for programs (docs/NVIDIA.md, stage 5):
//! address spaces with rs2's own page tables, video memory, and channels
//! for the graphics engine or a copy engine alone. The kernel has it as
//! its 3D GPU ([`Gpu3d`]) and makes nouveau's interface for Mesa's NVK of
//! it (`api::gpu_nouveau`).
//!
//! Locks, in this order: a space's tables, a channel's ring, GSP-RM; the
//! spin locks are held for a moment only, with none of the others taken
//! inside.

use alloc::collections::{BTreeMap, VecDeque};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{fence, AtomicBool, AtomicU64, Ordering};

use nvhw::boot::StaticInfo;
use nvhw::chip::Family;
use nvhw::disp;
use nvhw::fw::PAGE;
use nvhw::mmu::{self, AddressSpace, Place, Tables};
use nvhw::push::{self, Push};
use nvhw::ranges::Ranges;
use nvhw::rm::{self, ContextBuffer, Engine, Generation, Promoted};
use rs2_ddk::dma::Dma;
use rs2_ddk::gpu3d::{self, *};
use rs2_ddk::sync::{Mutex, MutexGuard, SpinLock};
use rs2_ddk::{log, time};

use crate::disp::Port;
use crate::gsp::{Gsp, LIMIT};
use crate::screen::Screen;
use crate::Mmio;

/// rs2's names for GSP-RM's objects. Each address space is a client of
/// its own (`CLIENT` and its number), whose end is that of all it has;
/// number 0 asks about the card.
pub const CLIENT: u32 = 0xc1d0_0000;
pub const DEVICE: u32 = 0xde1d_0000;
const SUBDEVICE: u32 = 0x5d1d_0000;
const SPACE: u32 = 0x90f1_0000;
/// These with the channel's number.
const CHANNEL: u32 = 0xf1f0_0000;
const OBJECTS: [u32; 4] = [0x3d00_0000, 0xc000_0000, 0x4000_0000, 0x2d00_0000];
const COPY: u32 = 0xcab5_0000;
/// Channels' numbers in their engine's list, beyond any of GSP-RM's own.
const NUMBERS: core::ops::Range<u32> = 33..33 + 255;

/// The window on video memory in BAR 0.
const WINDOW_AT: u32 = 0x70_0000;

/// Above the programs' addresses: what all graphics channels share, then
/// 1 GB for each channel by its number.
const SHARED_AT: u64 = NVIDIA_USER_END;
const EACH: u64 = 1 << 30;

/// A channel's own pages: the ring, the commands that end each piece of
/// work, the ones it begins with, the done counter, GSP-RM's counters.
const ENTRIES: u64 = 2048;
const RING: usize = 0;
const ENDS: usize = RING + ENTRIES as usize * 8;
const END: usize = 64;
const MOST_WORK: u64 = 512;
const BEGIN: usize = ENDS + END * MOST_WORK as usize;
const DONE: usize = BEGIN + PAGE;
const USER: usize = DONE + PAGE;
const OWN_SIZE: usize = USER + PAGE;
/// Where a graphics channel's context buffers are in its gigabyte.
const CONTEXT: u64 = 16 << 20;
/// Pushes at once; the end of the work takes one more entry.
pub const MOST_PUSHES: usize = 1023;

/// A fence: the channel (never the same one again), its piece of work.
const WORK_BITS: u32 = 40;

/// Errors for the class, told in the log where they are unexpected.
type R<T> = gpu3d::Result<T>;

/// Page tables in system memory.
#[derive(Default)]
pub struct Pages {
    all: BTreeMap<u64, Dma>,
    /// Out of use, but perhaps still in the GPU's caches.
    retired: Vec<Dma>,
}

impl Pages {
    fn at(&self, table: u64, entry: usize) -> *mut u64 {
        assert!(entry < PAGE / 8);
        self.all.get(&table).expect("a table of this space").ptr(entry * 8).cast()
    }
}

impl Tables for Pages {
    fn new_table(&mut self) -> nvhw::Result<u64> {
        let d = Dma::below(PAGE, LIMIT).ok_or(nvhw::Error::Truncated)?;
        let at = d.addr(0);
        self.all.insert(at, d);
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
    fn retire(&mut self, table: u64) {
        self.retired.extend(self.all.remove(&table));
    }
}

pub fn r32(d: &Dma, at: usize) -> u32 {
    assert!(at + 4 <= d.len());
    // SAFETY: inside the block, which the card writes to: volatile.
    unsafe { d.ptr(at).cast::<u32>().read_volatile() }
}

pub fn w32(d: &Dma, at: usize, v: u32) {
    assert!(at + 4 <= d.len());
    // SAFETY: as above.
    unsafe { d.ptr(at).cast::<u32>().write_volatile(v) }
}

fn r64(d: &Dma, at: usize) -> u64 {
    assert!(at + 8 <= d.len() && at % 8 == 0);
    // SAFETY: as above, and in one piece.
    unsafe { d.ptr(at).cast::<u64>().read_volatile() }
}

/// Video memory of rs2's, free again when dropped.
pub struct Video {
    pieces: Vec<(u64, u64)>,
    from: Arc<SpinLock<Ranges>>,
}

impl Video {
    pub fn at(&self) -> u64 {
        self.pieces[0].0
    }

    pub fn len(&self) -> u64 {
        self.pieces.iter().map(|p| p.1).sum()
    }
}

impl Video {
    /// Its address, if it is in one piece, as the display engine needs it.
    pub fn one_piece(&self) -> Option<u64> {
        let &(first, mut end) = self.pieces.first()?;
        end += first;
        self.pieces[1..].iter().all(|&(at, len)| core::mem::replace(&mut end, at + len) == at).then_some(first)
    }
}

impl Drop for Video {
    fn drop(&mut self) {
        let mut r = self.from.lock();
        self.pieces.iter().for_each(|&(at, len)| r.give(at, len));
    }
}

pub struct Space {
    client: u32,
    tables: Mutex<AddressSpace<Pages>>,
    /// What all graphics channels share is mapped.
    shared: AtomicBool,
}

struct Ring {
    /// Entries put in it so far, and those of the last work done.
    put: u64,
    read: u64,
    /// Pieces of work given out.
    given: u64,
    /// Not known to be done: the work, `put` after it.
    waiting: VecDeque<(u64, u64)>,
}

pub struct Channel {
    /// Its name to the kernel, never used again.
    id: u64,
    number: u32,
    runlist: u32,
    space: Arc<Space>,
    /// The address of its gigabyte.
    base: u64,
    own: Dma,
    _fault: Dma,
    _instance: Video,
    context: SpinLock<Vec<Video>>,
    ring: Mutex<Ring>,
    given: AtomicU64,
    dead: AtomicBool,
}

impl Channel {
    fn done(&self) -> u64 {
        r64(&self.own, DONE)
    }
}

pub struct Card {
    pub io: Mmio,
    pub name: String,
    pub info: StaticInfo,
    about: NvidiaInfo,
    kind: &'static Generation,
    gsp: Mutex<Gsp>,
    graphics: Engine,
    copy: Engine,
    /// The copy engine graphics channels can use.
    graphics_copy: Option<Engine>,
    fault_size: usize,
    buffers: Vec<ContextBuffer>,
    /// The shared ones of them, in the same order.
    shared: SpinLock<Option<Arc<Vec<Video>>>>,
    memory: Arc<SpinLock<Ranges>>,
    window: SpinLock<()>,
    display_memory: SpinLock<Option<Video>>,
    /// The display engine, if GSP-RM started it, and the outputs.
    outputs: SpinLock<Option<(disp::Static, Vec<Port>)>>,
    screen: SpinLock<Option<Arc<Screen>>>,
    forget: Mutex<()>,
    spaces: SpinLock<BTreeMap<u64, Arc<Space>>>,
    channels: SpinLock<BTreeMap<u64, Arc<Channel>>>,
    videos: SpinLock<BTreeMap<u64, Arc<Video>>>,
    next: AtomicU64,
    /// GSP-RM runs.
    up: AtomicBool,
}

/// What the PCI configuration says, for [`NvidiaInfo`].
pub fn about(d: &rs2_ddk::pci::Device, chip: &str, chipset: u32) -> NvidiaInfo {
    let mut c = [0; 16];
    c.iter_mut().zip(chip.bytes()).for_each(|(c, b)| *c = b);
    NvidiaInfo {
        vendor: d.0.vendor,
        device: d.0.device,
        subvendor: d.read16(0x2c),
        subsystem: d.read16(0x2e),
        revision: d.read(8) & 0xff,
        bdf: u32::from(d.0.bus) << 8 | u32::from(d.0.dev) << 3 | u32::from(d.0.func),
        chipset,
        gpcs: 0,
        tpcs: 0,
        graphics: [0; 6],
        copy: [0; 2],
        most_pushes: MOST_PUSHES as u32,
        _reserved: 0,
        memory: 0,
        usable: 0,
        chip: c,
        name: [0; 64],
    }
}

fn no_memory<T>(v: Option<T>) -> R<T> {
    v.ok_or(GPU_E_NO_MEMORY)
}

impl Card {
    /// Ask GSP-RM about the card, and have the graphics engine set up its
    /// context once.
    pub fn new(mut gsp: Gsp, info: StaticInfo, mut about: NvidiaInfo) -> crate::gsp::Result<Card> {
        let (io, name, kind) = (gsp.io(), gsp.name().to_string(), gsp.kind());
        client(&mut gsp, CLIENT)?;
        let mut all = Vec::new();
        loop {
            let mut ask = alloc::vec![0; rm::ENGINES_SIZE];
            ask[..4].copy_from_slice(&(all.len() as u32).to_le_bytes());
            let a = gsp.control(CLIENT, SUBDEVICE, rm::ENGINES, &ask).map_err(|e| format!("engines: {e}"))?;
            let (some, more) = rm::engines(&a).map_err(|e| format!("engines: {e:?}"))?;
            let none = some.is_empty();
            all.extend(some);
            if !more || none {
                break;
            }
        }
        let list: Vec<String> = all.iter().map(|e| format!("{:#x} on {}", e.kind, e.runlist)).collect();
        log!("nvgpu {name}: engines: {}", list.join(", "));
        let copy = rm::copy_engine(&all).ok_or("no copy engine")?;
        let graphics = *all.iter().find(|e| e.kind == rm::GRAPHICS).ok_or("no graphics engine")?;
        let graphics_copy = rm::graphics_copy_engine(&all);

        let size = gsp.control(CLIENT, SUBDEVICE, rm::FAULT_BUFFER_SIZE, &[0; 4]).map_err(|e| format!("fault buffer: {e}"))?;
        let size = size.first_chunk().map(|b| u32::from_le_bytes(*b)).filter(|s| (1..=1 << 20).contains(s)).ok_or("fault buffer: no size")?;
        let a = gsp.control(info.client, info.subdevice, rm::SHADERS, &alloc::vec![0; rm::SHADERS_SIZE]).map_err(|e| format!("shaders: {e}"))?;
        let (gpcs, tpcs) = rm::shaders(&a).map_err(|e| format!("shaders: {e:?}"))?;
        let a = gsp.control(info.client, info.subdevice, rm::CONTEXT_BUFFERS, &alloc::vec![0; rm::CONTEXT_BUFFERS_SIZE]).map_err(|e| format!("context: {e}"))?;
        let mut buffers = rm::context_buffers(&a).map_err(|e| format!("context: {e:?}"))?;
        for b in &mut buffers {
            if b.id == rm::ATTRIBUTES {
                b.alignment = b.alignment.max(b.size.next_power_of_two());
            }
        }
        log!("nvgpu {name}: {gpcs} graphics clusters with {tpcs} texture clusters; graphics copy engine {graphics_copy:?}");
        for b in &buffers {
            log!("nvgpu {name}: context buffer {}: {:#x} bytes at {:#x}{}", b.id, b.size, b.alignment, if b.shared { ", shared" } else { "" });
        }

        let (free, len) = info.free;
        log!("nvgpu {name}: free video memory {free:#x} to {:#x}", free + len);
        about.gpcs = gpcs;
        about.tpcs = tpcs;
        about.memory = info.memory;
        about.usable = len;
        about.graphics = [kind.three_d, kind.compute, kind.inline, rm::TWO_D, if graphics_copy.is_some() { kind.copy } else { 0 }, 0];
        about.copy = [kind.copy, 0];
        about.name.iter_mut().zip(info.name.bytes()).take(63).for_each(|(c, b)| *c = b);
        let card = Card {
            io,
            name,
            info,
            about,
            kind,
            gsp: Mutex::new(gsp),
            graphics,
            copy,
            graphics_copy,
            fault_size: size as usize,
            buffers,
            shared: SpinLock::new(None),
            memory: Arc::new(SpinLock::new(Ranges::new(free, len))),
            window: SpinLock::new(()),
            display_memory: SpinLock::new(None),
            outputs: SpinLock::new(None),
            screen: SpinLock::new(None),
            forget: Mutex::new(()),
            spaces: SpinLock::new(BTreeMap::new()),
            channels: SpinLock::new(BTreeMap::new()),
            videos: SpinLock::new(BTreeMap::new()),
            next: AtomicU64::new(1),
            up: AtomicBool::new(true),
        };
        let r = card.first_context();
        if r.is_err() {
            card.stop();
        }
        r.map(|()| {
            card.look_at_outputs();
            card
        })
    }

    /// Which outputs there are; programs can use the card without any.
    fn look_at_outputs(&self) {
        let memory = match self.piece(disp::INSTANCE_SIZE, disp::INSTANCE_SIZE) {
            Ok(m) => m,
            Err(e) => return log!("nvgpu {}: no video memory for the display engine: error {e}", self.name),
        };
        let mut g = self.gsp.lock();
        let r = crate::disp::start(&mut g, (self.info.client, self.info.subdevice), CLIENT, DEVICE, memory.at());
        // The engine has the memory from here on.
        *self.display_memory.lock() = Some(memory);
        match r.and_then(|s| Ok((s, crate::disp::ports(&mut g, CLIENT)?))) {
            Ok((s, ports)) => {
                crate::disp::tell(self, &s, &ports);
                *self.outputs.lock() = Some((s, ports));
            }
            Err(e) => log!("nvgpu {}: outputs: {e}", self.name),
        }
    }

    pub fn family(&self) -> Family {
        self.gsp.lock().family()
    }

    /// Write the beginning of the display engine's own memory.
    pub fn display_memory(&self, words: &[u32]) -> Option<()> {
        let memory = self.display_memory.lock();
        let at = memory.as_ref()?.at();
        words.iter().enumerate().for_each(|(i, &v)| self.with_window(at + i as u64 * 4, |io, reg| io.w(reg, v)));
        // Read back: it is there before the engine is told of it.
        self.with_window(at, |io, reg| io.r(reg));
        Some(())
    }

    pub fn gsp(&self) -> MutexGuard<'_, Gsp> {
        self.gsp.lock()
    }

    pub fn screen(&self) -> Option<Arc<Screen>> {
        self.screen.lock().clone()
    }

    /// Have a monitor's output lit; or, `forced`, HDMI's with nothing on
    /// it.
    pub fn light(&self, forced: Option<(u32, u32)>) {
        let Some((s, ports)) = self.outputs.lock().clone() else { return };
        let port = match forced {
            Some(_) => ports.iter().find(|p| !p.output.displayport()),
            None => ports.iter().find(|p| p.connected),
        };
        let Some(port) = port else {
            return log!("nvgpu {}: no output to light", self.name);
        };
        match Screen::new(self, port, forced, &s) {
            Ok(s) => *self.screen.lock() = Some(Arc::new(s)),
            Err(e) => log!("nvgpu {}: output {:#x}: {e}", self.name, port.display),
        }
    }

    /// The first graphics channel fills what all later ones share.
    fn first_context(&self) -> crate::gsp::Result<()> {
        let space = self.new_space().map_err(|e| format!("first address space: error {e}"))?;
        let c = self.new_channel(space, true).map_err(|e| format!("first graphics channel: error {e}"));
        let r = c.and_then(|c| self.end_channel(c).map_err(|e| format!("first graphics channel's end: error {e}")));
        let _ = self.end_space(space);
        r?;
        log!("nvgpu {}: the graphics engine's context is set up", self.name);
        Ok(())
    }

    /// What GSP-RM had to say; stopped channels are marked. From the
    /// module's thread, again and again.
    pub fn listen(&self) {
        let mut g = self.gsp.lock();
        if let Err(e) = g.listen() {
            if self.up.swap(false, Ordering::SeqCst) {
                log!("nvgpu {}: {e}; the card is not used any more", self.name);
            }
        }
        for e in g.errors.drain(..) {
            let hit = self.channels.lock().values().find(|c| c.number == e.channel).cloned();
            if let Some(c) = hit {
                c.dead.store(true, Ordering::SeqCst);
            }
        }
        drop(g);
    }

    /// End GSP-RM, and with it all there is.
    pub fn stop(&self) {
        if let Some(s) = self.screen() {
            s.dark(self);
        }
        self.up.store(false, Ordering::SeqCst);
        let mut g = self.gsp.lock();
        match g.stop() {
            Ok(()) => {}
            Err(e) => {
                log!("nvgpu {}: GSP-RM's end FAILED: {e}", self.name);
                g.report();
            }
        }
    }

    fn check(&self) -> R<()> {
        if self.up.load(Ordering::SeqCst) { Ok(()) } else { Err(GPU_E_NO_GPU) }
    }

    /// GSP-RM's or the page tables' refusal, for the log.
    fn refused(&self, what: &str) -> impl Fn(String) -> i32 + '_ {
        let what = what.to_string();
        move |e| {
            log!("nvgpu {}: {what}: {e}", self.name);
            GPU_E_REFUSED
        }
    }

    // ---- Video memory ----

    /// One piece, zeroed.
    pub fn piece(&self, len: u64, align: u64) -> R<Video> {
        let len = len.next_multiple_of(PAGE as u64);
        let at = no_memory(self.memory.lock().take(len, align))?;
        let v = Video { pieces: alloc::vec![(at, len)], from: self.memory.clone() };
        for part in (at..at + len).step_by(PAGE) {
            self.with_window(part, |io, reg| (0..PAGE as u32).step_by(4).for_each(|i| io.w(reg + i, 0)));
        }
        Ok(v)
    }

    /// `f` with the register the byte at `at` appears in; it and what
    /// follows on its page.
    pub fn with_window<T>(&self, at: u64, f: impl FnOnce(Mmio, u32) -> T) -> T {
        let _w = self.window.lock();
        self.io.w(self.kind.window, (at >> 16) as u32);
        f(self.io, WINDOW_AT + (at & 0xffff) as u32)
    }

    pub fn new_video(&self, len: u64) -> R<u64> {
        self.check()?;
        let pieces = no_memory(self.memory.lock().take_pieces(len))?;
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        self.videos.lock().insert(id, Arc::new(Video { pieces, from: self.memory.clone() }));
        Ok(id)
    }

    /// A piece with a name, for [`Card::bind`] and [`Card::end_video`].
    pub fn keep(&self, v: Video) -> (u64, Arc<Video>) {
        let (id, v) = (self.next.fetch_add(1, Ordering::Relaxed), Arc::new(v));
        self.videos.lock().insert(id, v.clone());
        (id, v)
    }

    pub fn end_video(&self, id: u64) -> R<()> {
        let gone = self.videos.lock().remove(&id);
        gone.map(|_| ()).ok_or(GPU_E_NO_CONTEXT)
    }

    /// Free video memory, in bytes.
    pub fn left(&self) -> u64 {
        self.memory.lock().left
    }

    pub fn video(&self, id: u64) -> R<Arc<Video>> {
        self.videos.lock().get(&id).cloned().ok_or(GPU_E_NO_CONTEXT)
    }

    // ---- Address spaces ----

    pub fn new_space(&self) -> R<u64> {
        self.check()?;
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let client = CLIENT | (id as u32 & 0xffff);
        let tables = AddressSpace::new(Pages::default(), self.kind.tables).map_err(|_| GPU_E_NO_MEMORY)?;
        fence(Ordering::SeqCst);
        let mut g = self.gsp.lock();
        let made = self::client(&mut g, client).and_then(|()| {
            g.alloc(client, DEVICE, SPACE, rm::ADDRESS_SPACE, &rm::address_space_params())?;
            g.call(rm::SET_PAGE_DIRECTORY, &rm::page_directory(client, DEVICE, SPACE, tables.root, self.kind.tables), 5000)
        });
        if let Err(e) = made {
            if g.free(client, client, client).is_err() {
                core::mem::forget(tables);
            }
            return Err(self.refused("address space")(e));
        }
        drop(g);
        self.spaces.lock().insert(id, Arc::new(Space { client, tables: Mutex::new(tables), shared: AtomicBool::new(false) }));
        Ok(id)
    }

    fn space(&self, id: u64) -> R<Arc<Space>> {
        self.spaces.lock().get(&id).cloned().ok_or(GPU_E_NO_CONTEXT)
    }

    pub fn end_space(&self, id: u64) -> R<()> {
        let s = self.space(id)?;
        if self.channels.lock().values().any(|c| Arc::ptr_eq(&c.space, &s)) {
            return Err(GPU_E_BUSY);
        }
        self.spaces.lock().remove(&id);
        let r = if self.up.load(Ordering::SeqCst) { self.gsp.lock().free(s.client, s.client, s.client) } else { Ok(()) };
        r.map_err(|e| {
            // The card may still read the tables.
            core::mem::forget(s);
            self.refused("address space")(e)
        })
    }

    /// Have the GPU forget what it has cached of the tables with `root`.
    fn forget(&self, root: u64) -> R<()> {
        fence(Ordering::SeqCst);
        let _f = self.forget.lock();
        let regs = rm::forget(root);
        regs.iter().for_each(|&(r, v)| self.io.w(r, v));
        let began = rs2_ddk::kernel::rdtsc();
        while self.io.r(regs[2].0) >> 31 != 0 {
            if rs2_ddk::kernel::rdtsc() - began > 1000 * rs2_ddk::kernel::tsc_per_ms() {
                log!("nvgpu {}: page table caches not cleared after 1 s ({:08x})", self.name, self.io.r(regs[2].0));
                return Err(GPU_E_TIMEOUT);
            }
            core::hint::spin_loop();
        }
        Ok(())
    }

    /// Change the tables with `f`; the GPU sees it when this returns.
    fn change<T>(&self, s: &Space, f: impl FnOnce(&mut AddressSpace<Pages>) -> nvhw::Result<T>) -> R<T> {
        let mut t = s.tables.lock();
        let r = f(&mut t);
        self.forget(t.root)?;
        t.tables.retired.clear();
        r.map_err(|e| match e {
            nvhw::Error::Truncated => GPU_E_NO_MEMORY,
            _ => GPU_E_BAD_ADDRESS,
        })
    }

    /// [`NvidiaBind`], with its pages.
    pub fn bind(&self, space: u64, b: &NvidiaBind, pages: &[u64]) -> R<()> {
        self.check()?;
        let s = self.space(space)?;
        if b.va.checked_add(b.len).is_none_or(|e| e > NVIDIA_USER_END) || (b.va | b.len | b.offset) % PAGE as u64 != 0 {
            return Err(GPU_E_BAD_ADDRESS);
        }
        let system: Vec<(u64, u64)>;
        let (place, video);
        let from: &[(u64, u64)] = if !pages.is_empty() {
            if pages.len() as u64 * (PAGE as u64) < b.len {
                return Err(GPU_E_BAD_ADDRESS);
            }
            place = Place::System;
            system = runs(pages);
            &system
        } else if b.video != 0 {
            video = self.video(b.video)?;
            if b.offset.checked_add(b.len).is_none_or(|e| e > video.len()) {
                return Err(GPU_E_BAD_ADDRESS);
            }
            place = Place::Video;
            &video.pieces
        } else {
            return self.change(&s, |t| t.unmap(b.va, b.len, b.sparse != 0));
        };
        let how = mmu::Page { kind: b.kind as u8, ..place.into() };
        self.change(&s, |t| {
            t.unmap(b.va, b.len, false)?;
            let (mut va, end, mut skip) = (b.va, b.va + b.len, if place == Place::Video { b.offset } else { 0 });
            for &(at, len) in from {
                if va == end {
                    break;
                }
                if skip >= len {
                    skip -= len;
                    continue;
                }
                let n = (len - skip).min(end - va);
                t.map(va, at + skip, n, how)?;
                va += n;
                skip = 0;
            }
            Ok(())
        })
    }

    // ---- Channels ----

    pub fn new_channel(&self, space: u64, graphics: bool) -> R<u64> {
        self.check()?;
        let space = self.space(space)?;
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let own = no_memory(Dma::below(OWN_SIZE, LIMIT))?;
        let fault = no_memory(Dma::below(self.fault_size, LIMIT))?;
        let instance = self.piece(PAGE as u64, 0)?;
        let engine = if graphics { self.graphics } else { self.copy };
        let c = {
            let mut all = self.channels.lock();
            // None is left: the kernel says ENOSPC.
            let number = NUMBERS.into_iter().find(|n| all.values().all(|c| c.number != *n)).ok_or(GPU_E_BUSY)?;
            let c = Arc::new(Channel {
                id,
                number,
                runlist: engine.runlist,
                space,
                base: SHARED_AT + u64::from(number) * EACH,
                own,
                _fault: fault,
                _instance: instance,
                context: SpinLock::new(Vec::new()),
                ring: Mutex::new(Ring { put: 0, read: 0, given: 0, waiting: VecDeque::new() }),
                given: AtomicU64::new(0),
                dead: AtomicBool::new(false),
            });
            all.insert(id, c.clone());
            c
        };
        let r = self.set_up(&c, engine, graphics);
        if r.is_err() {
            let _ = self.end_channel(id);
        }
        r.map(|()| id)
    }

    fn set_up(&self, c: &Channel, engine: Engine, graphics: bool) -> R<()> {
        let (client, object) = (c.space.client, CHANNEL | c.number);
        self.change(&c.space, |t| t.map(c.base, c.own.addr(0), OWN_SIZE as u64, Place::System))?;
        let p = rm::channel_params(&rm::Channel {
            space: SPACE,
            engine: engine.kind,
            id: c.number,
            ring: c.base + RING as u64,
            entries: ENTRIES as u32,
            instance: c._instance.at(),
            user: c.own.addr(USER),
            fault_buffer: c._fault.addr(0),
            fault_buffer_size: self.fault_size as u32,
        });
        let promoted = if graphics { Some(self.context(c)?) } else { None };
        let mut g = self.gsp.lock();
        let r = (|| {
            g.alloc(client, DEVICE, object, self.kind.channel, &p)?;
            g.control(client, object, rm::BIND, &rm::bind_params(engine.kind))?;
            g.control(client, object, rm::SCHEDULE, &rm::schedule_params())?;
            if let Some(buffers) = promoted {
                let p = rm::promote_params(client, object, &buffers).map_err(|e| format!("context: {e:?}"))?;
                g.control(client, SUBDEVICE, rm::PROMOTE_CONTEXT, &p)?;
                for (name, class) in OBJECTS.into_iter().zip(self.about.graphics) {
                    g.alloc(client, object, name | c.number, class, &[])?;
                }
            }
            if let Some(e) = if graphics { self.graphics_copy } else { Some(engine) } {
                g.alloc(client, object, COPY | c.number, self.kind.copy, &rm::copy_params(e.kind))?;
            }
            Ok(())
        })();
        drop(g);
        r.map_err(self.refused("channel"))?;

        // Which engines there are; that they answer shows the channel works.
        let mut p = Push::default();
        if graphics {
            p.use_graphics(self.kind);
        }
        if !graphics || self.graphics_copy.is_some() {
            p.use_copy(self.kind);
        }
        assert!(p.0.len() * 4 <= PAGE);
        p.0.iter().enumerate().for_each(|(i, &v)| w32(&c.own, BEGIN + i * 4, v));
        let f = self.submit_to(c, &[NvidiaPush { va: c.base + BEGIN as u64, len: p.0.len() as u32 * 4, flags: 0 }])?;
        if self.wait(f, 5000)? && !c.dead.load(Ordering::SeqCst) {
            return Ok(());
        }
        log!("nvgpu {}: channel {} does not start (ring read to {} of {})", self.name, c.number, r32(&c.own, USER + rm::GP_GET), r32(&c.own, USER + rm::GP_PUT));
        Err(GPU_E_STUCK)
    }

    /// A graphics channel's context buffers, in memory and mapped; those
    /// all share too, the first time in this space (and filled, the very
    /// first time).
    fn context(&self, c: &Channel) -> R<Vec<Promoted>> {
        let known = self.shared.lock().clone();
        let first = known.is_none();
        let shared = match known {
            Some(s) => s,
            None => {
                let s = self.buffers.iter().filter(|b| b.shared).map(|b| self.piece(b.size, b.alignment)).collect::<R<Vec<_>>>()?;
                let s = Arc::new(s);
                *self.shared.lock() = Some(s.clone());
                s
            }
        };
        let new_here = !c.space.shared.swap(true, Ordering::SeqCst);
        let (mut shared_va, mut own_va, mut n) = (SHARED_AT, c.base + CONTEXT, 0);
        let (mut out, mut maps, mut own) = (Vec::new(), Vec::new(), Vec::new());
        for b in &self.buffers {
            let (va, at) = if b.shared {
                n += 1;
                (&mut shared_va, shared[n - 1].at())
            } else {
                own.push(self.piece(b.size, b.alignment)?);
                (&mut own_va, own[own.len() - 1].at())
            };
            *va = va.next_multiple_of(b.alignment.max(mmu::LARGE));
            if !b.shared || new_here {
                maps.push((*va, at, b.size, mmu::Page { privileged: true, read_only: b.read_only, ..Place::Video.into() }));
            }
            out.push(Promoted { id: b.id, at, va: *va, size: b.size, fill: b.fill && (first || !b.shared) });
            *va += b.size;
        }
        assert!(shared_va <= SHARED_AT + u64::from(NUMBERS.start) * EACH && own_va <= c.base + EACH);
        *c.context.lock() = own;
        self.change(&c.space, |t| maps.iter().try_for_each(|&(va, at, len, how)| t.map(va, at, len, how)))?;
        Ok(out)
    }

    fn channel(&self, id: u64) -> R<Arc<Channel>> {
        self.channels.lock().get(&id).cloned().ok_or(GPU_E_NO_CONTEXT)
    }

    /// Whether channel `id` was stopped after an error.
    pub fn dead(&self, id: u64) -> R<bool> {
        Ok(self.channel(id)?.dead.load(Ordering::SeqCst) || !self.up.load(Ordering::SeqCst))
    }

    pub fn end_channel(&self, id: u64) -> R<()> {
        let c = self.channel(id)?;
        // What it has to do still, if it does it soon.
        let _ = self.wait(id << WORK_BITS | c.given.load(Ordering::SeqCst), 2000);
        let object = CHANNEL | c.number;
        let r = if self.up.load(Ordering::SeqCst) {
            // Its engines' objects and its context go with it. Freeing what
            // was never made is no error.
            self.gsp.lock().free(c.space.client, DEVICE, object)
        } else {
            Ok(())
        };
        if let Err(e) = r {
            // The card may still use its memory, so nobody else gets it.
            c.dead.store(true, Ordering::SeqCst);
            return Err(self.refused("channel's end")(e));
        }
        let unmapped = self.change(&c.space, |t| t.unmap(c.base, EACH, false));
        self.channels.lock().remove(&id);
        if unmapped.is_err() {
            core::mem::forget(c);
        }
        unmapped
    }

    pub fn submit(&self, id: u64, pushes: &[NvidiaPush]) -> R<u64> {
        self.check()?;
        self.submit_to(&*self.channel(id)?, pushes)
    }

    fn submit_to(&self, c: &Channel, pushes: &[NvidiaPush]) -> R<u64> {
        if pushes.len() > MOST_PUSHES {
            return Err(GPU_E_TOO_BIG);
        }
        let entries: Vec<u64> = pushes
            .iter()
            .filter(|p| p.len != 0)
            .map(|p| {
                let e = push::ring_entry(p.va, p.len as usize / 4).map_err(|_| GPU_E_BAD_ADDRESS)?;
                Ok(e | if p.flags & NVIDIA_PUSH_NO_PREFETCH != 0 { push::NO_PREFETCH } else { 0 })
            })
            .collect::<R<_>>()?;
        let need = entries.len() as u64 + 1;
        let mut ring = c.ring.lock();
        let r = &mut *ring;
        let end = time::uptime_ms() + 10_000;
        loop {
            if c.dead.load(Ordering::SeqCst) || !self.up.load(Ordering::SeqCst) {
                return Err(GPU_E_BANNED);
            }
            let done = c.done();
            while let Some(&(_, put)) = r.waiting.front().filter(|w| w.0 <= done) {
                r.read = put;
                r.waiting.pop_front();
            }
            // One entry stays empty: a full ring looks like an empty one.
            if r.put - r.read + need < ENTRIES && (r.waiting.len() as u64) < MOST_WORK {
                break;
            }
            if time::uptime_ms() >= end {
                return Err(GPU_E_HANG);
            }
            time::sleep_ms(1);
        }

        let work = r.given + 1;
        let at = ENDS + (work % MOST_WORK) as usize * END;
        let mut p = Push::default();
        p.fence(c.base + DONE as u64, work);
        assert!(p.0.len() * 4 <= END);
        p.0.iter().enumerate().for_each(|(i, &v)| w32(&c.own, at + i * 4, v));
        let last = push::ring_entry(c.base + at as u64, p.0.len()).map_err(|_| GPU_E_BAD_ADDRESS)?;
        for e in entries.into_iter().chain([last]) {
            let slot = RING + (r.put % ENTRIES) as usize * 8;
            w32(&c.own, slot, e as u32);
            w32(&c.own, slot + 4, (e >> 32) as u32);
            r.put += 1;
        }
        r.given = work;
        r.waiting.push_back((work, r.put));
        c.given.store(work, Ordering::SeqCst);
        fence(Ordering::SeqCst);
        w32(&c.own, USER + rm::GP_PUT, (r.put % ENTRIES) as u32);
        fence(Ordering::SeqCst);
        self.io.w(rm::DOORBELL, rm::doorbell(self.kind, c.number, c.runlist));
        Ok(c.id << WORK_BITS | work)
    }

    /// Done, or never to be: its channel is gone or was stopped.
    fn finished(&self, f: u64) -> bool {
        match self.channels.lock().get(&(f >> WORK_BITS)) {
            Some(c) => c.done() >= f & ((1 << WORK_BITS) - 1) || c.dead.load(Ordering::SeqCst) || !self.up.load(Ordering::SeqCst),
            None => true,
        }
    }

    /// The card has no interrupt here yet: look often at first, for what
    /// takes a moment only, then every millisecond.
    pub fn wait(&self, f: u64, ms: u64) -> R<bool> {
        let began = rs2_ddk::kernel::rdtsc();
        let per_ms = rs2_ddk::kernel::tsc_per_ms().max(1);
        loop {
            if self.finished(f) {
                return Ok(true);
            }
            let spent = rs2_ddk::kernel::rdtsc() - began;
            if spent / per_ms >= ms {
                return Ok(self.finished(f));
            }
            if spent < per_ms / 20 || !rs2_ddk::thread::may_sleep() {
                core::hint::spin_loop();
            } else if spent < 2 * per_ms {
                time::yield_now();
            } else {
                time::sleep_ms(1);
            }
        }
    }

    pub fn time(&self) -> u64 {
        let [lo, hi] = rm::TIME;
        loop {
            let h = self.io.r(hi);
            let l = self.io.r(lo);
            if self.io.r(hi) == h {
                return u64::from(h) << 32 | u64::from(l);
            }
        }
    }
}

/// Pages that follow each other, together.
fn runs(pages: &[u64]) -> Vec<(u64, u64)> {
    let mut out: Vec<(u64, u64)> = Vec::new();
    for &p in pages {
        match out.last_mut() {
            Some(l) if l.0 + l.1 == p => l.1 += PAGE as u64,
            _ => out.push((p, PAGE as u64)),
        }
    }
    out
}

fn client(g: &mut Gsp, client: u32) -> crate::gsp::Result<()> {
    g.alloc(client, client, client, rm::CLIENT, &rm::client_params(client)).map_err(|e| format!("client: {e}"))?;
    g.alloc(client, client, DEVICE, rm::DEVICE, &rm::device_params(client)).map_err(|e| format!("device: {e}"))?;
    g.alloc(client, DEVICE, SUBDEVICE, rm::SUBDEVICE, &rm::subdevice_params()).map_err(|e| format!("subdevice: {e}"))
}

/// The kernel's side of it.
pub struct Class(pub Arc<Card>);

impl Gpu3d for Class {
    fn kind(&self) -> u32 {
        GPU3D_NVIDIA
    }

    fn flags(&self) -> u32 {
        if self.0.screen().is_some() { GPU3D_F_FLIP } else { 0 }
    }

    fn query(&self, what: u32, _arg: u64) -> Option<Vec<u8>> {
        let c = &self.0;
        match what {
            _ if c.check().is_err() => None,
            GPU3D_Q_NVIDIA_INFO => Some(gpu3d::bytes(&c.about)),
            GPU3D_Q_NVIDIA_USED => Some(gpu3d::bytes(&(c.info.memory - c.left()))),
            GPU3D_Q_FLIPPED => c.screen().map(|s| gpu3d::bytes(&s.flipped())),
            GPU3D_Q_TIMESTAMP => Some(gpu3d::bytes(&c.time())),
            _ => None,
        }
    }

    fn create(&self, kind: u32, desc: &[u8], _pages: &[u64]) -> R<u64> {
        match kind {
            GPU3D_O_VM => self.0.new_space(),
            GPU3D_O_CONTEXT => {
                let d = gpu3d::read::<NvidiaContext>(desc).ok_or(GPU_E_NOT_SUPPORTED)?;
                match d.engine {
                    NVIDIA_CONTEXT_GRAPHICS => self.0.new_channel(d.vm, true),
                    NVIDIA_CONTEXT_COPY => self.0.new_channel(d.vm, false),
                    _ => Err(GPU_E_NOT_SUPPORTED),
                }
            }
            GPU3D_O_VIDEO => self.0.new_video(gpu3d::read::<u64>(desc).ok_or(GPU_E_NOT_SUPPORTED)?),
            _ => Err(GPU_E_NOT_SUPPORTED),
        }
    }

    fn destroy(&self, kind: u32, id: u64) -> R<()> {
        match kind {
            GPU3D_O_VM => self.0.end_space(id),
            GPU3D_O_CONTEXT => self.0.end_channel(id),
            GPU3D_O_VIDEO => self.0.end_video(id),
            _ => Err(GPU_E_NOT_SUPPORTED),
        }
    }

    fn control(&self, op: u32, id: u64, arg: &mut [u8]) -> R<()> {
        match op {
            GPU3D_C_NVIDIA_BIND => {
                let b = gpu3d::read::<NvidiaBind>(arg).ok_or(GPU_E_NOT_SUPPORTED)?;
                // SAFETY: the kernel gives `n` pages there, for this call.
                let pages = if b.pages.is_null() { &[][..] } else { unsafe { core::slice::from_raw_parts(b.pages, b.n) } };
                self.0.bind(id, &b, pages)
            }
            GPU3D_C_CONTEXT_BANNED => gpu3d::write(arg, u32::from(self.0.dead(id)?)),
            _ => Err(GPU_E_NOT_SUPPORTED),
        }
    }

    fn submit(&self, context: Option<u64>, _ring: Option<u32>, cmds: &[u8]) -> R<u64> {
        let pushes: Vec<NvidiaPush> = cmds.chunks_exact(16).filter_map(gpu3d::read).collect();
        self.0.submit(context.ok_or(GPU_E_NO_CONTEXT)?, &pushes)
    }

    fn fence_done(&self, fence: u64) -> bool {
        self.0.finished(fence)
    }

    fn fence_wait(&self, fence: u64, ms: u64) -> R<bool> {
        self.0.wait(fence, ms)
    }

    /// Each channel has its own: there is no last one of all.
    fn last_fence(&self, _submitted: bool) -> u64 {
        0
    }

    /// `handle` names video memory ([`GPU3D_O_VIDEO`]).
    fn flip(&self, handle: u64, stride: u32, w: u32, h: u32) -> bool {
        self.0.screen().zip(self.0.video(handle).ok()).is_some_and(|(s, v)| s.flip(handle, &v, stride, w, h))
    }

    fn end_flip(&self, from_tick: bool) -> bool {
        self.0.screen.try_lock().and_then(|s| s.clone()).is_some_and(|s| s.end_flip(from_tick))
    }

    /// The screen keeps the memory it shows until it shows something else.
    fn flip_release(&self, handle: u64, _bytes: u64) -> bool {
        self.0.screen().is_some_and(|s| s.flipped() == handle && s.end_flip(false))
    }

    fn flips(&self) -> u64 {
        self.0.screen().map_or(0, |s| s.flips())
    }
}
