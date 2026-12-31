//! A picture on one of the card's outputs (docs/NVIDIA.md, stage 6): the
//! display engine's channels, one head with one window, the pointer, and
//! page flips. The kernel's screens and PM draw into system memory; the
//! copy engine takes what changed to video memory, where the head reads.
//!
//! The monitor always gets the timing it likes best; other sizes are
//! scaled up to it by the head.
//!
//! Locks: the core channel, then the window's; never GSP-RM's inside.

use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{fence, AtomicBool, AtomicU32, AtomicU64, Ordering};

use nvhw::disp;
use nvhw::evo::{self, Commands, Context, Engine, Head, Link};
use nvhw::fw::PAGE;
use nvhw::mode::{self, Timing};
use nvhw::push::Push;
use rs2_ddk::display::{Framebuffer, FB_BGRX};
use rs2_ddk::dma::Dma;
use rs2_ddk::gpu3d::{NvidiaBind, NvidiaPush};
use rs2_ddk::sync::{Mutex, SpinLock};
use rs2_ddk::{kernel, log, time, Event};

use crate::card::{r32, w32, Card, Video, CLIENT, DEVICE};
use crate::disp::{aux, Port, COMMON};
use crate::gsp::{Gsp, Result, LIMIT};
use crate::Mmio;

/// The display engine's object, and what its channels' names begin with.
const ROOT: u32 = 0xca70 << 16;
/// The head used, and its window.
const HEAD: u32 = 0;
const WINDOW: u32 = 0;

/// Notes the engine writes: the core's, then the window's in turn.
const NOTE: usize = 16;
const NOTES: usize = 64;

/// The copy channel's addresses.
const COMMANDS: u64 = 0x1_0000_0000;
const DRAWN: u64 = 0x1_1000_0000;
const SHOWN: u64 = 0x1_8000_0000;

/// Without HDMI's scrambling, and what DVI's one link carries.
const MOST_HDMI: u32 = 340_000;
const MOST_DVI: u32 = 165_000;

const SUMS_SIZE: u64 = 64 << 10;

/// Changes waiting for their copy; more become one.
const MOST_CHANGES: usize = 32;
/// Longest wait for a frame.
const FRAME_MS: u64 = 200;

/// Sizes offered besides the monitor's own.
const SIZES: [(u32, u32); 11] =
    [(640, 480), (800, 600), (1024, 768), (1152, 864), (1280, 720), (1280, 1024), (1366, 768), (1600, 900), (1600, 1200), (1920, 1080), (2560, 1440)];

/// A channel of the display engine and its commands.
struct Line {
    io: Mmio,
    registers: u32,
    commands: Dma,
    /// Where the next command goes, in dwords.
    put: usize,
}

impl Line {
    fn new(g: &mut Gsp, own: (u32, u32), class: u32, instance: u32) -> Result<Line> {
        let commands = Dma::below(evo::PUSH_SIZE, LIMIT).ok_or("no memory")?;
        channel(g, own, class, instance, Some(commands.addr(0)))?;
        Ok(Line { io: g.io(), registers: evo::registers(class, instance), commands, put: 0 })
    }

    fn idle(&self) -> bool {
        self.io.r(self.registers + evo::GET) as usize == self.put * 4
    }

    /// False if there is no room before the engine has read more.
    fn send(&mut self, c: &Commands) -> bool {
        const WORDS: usize = evo::PUSH_SIZE / 4;
        assert!(c.words.len() < WORDS / 2);
        if self.put + c.words.len() + 1 > WORDS {
            if !self.idle() {
                return false;
            }
            w32(&self.commands, self.put * 4, Commands::JUMP);
            self.put = 0;
        }
        for &v in &c.words {
            w32(&self.commands, self.put * 4, v);
            self.put += 1;
        }
        fence(Ordering::SeqCst);
        self.io.w(self.registers + evo::PUT, self.put as u32 * 4);
        true
    }

    fn state(&self) -> String {
        format!("at {:#x} of {:#x}", self.io.r(self.registers + evo::GET), self.put * 4)
    }
}

fn channel(g: &mut Gsp, own: (u32, u32), class: u32, instance: u32, commands: Option<u64>) -> Result<()> {
    let name = |e| format!("display channel {class:#x}: {e}");
    g.control(own.0, own.1, evo::PUSH_BUFFER, &evo::push_buffer_params(class, instance, commands)).map_err(name)?;
    g.alloc(CLIENT, ROOT, class << 16 | instance, class, &evo::channel_params(class, instance)).map_err(name)
}

/// Wait for `done`, looking often; false after `ms`.
fn until(ms: u64, mut done: impl FnMut() -> bool) -> bool {
    let end = time::uptime_ms() + ms;
    loop {
        if done() {
            return true;
        }
        if time::uptime_ms() > end {
            return done();
        }
        // Asleep, not only yielding: a program's thread is here with
        // interrupts off, and the kernel's clock would stand still.
        if rs2_ddk::thread::may_sleep() { time::sleep_ms(1) } else { core::hint::spin_loop() }
    }
}

struct Window {
    line: Line,
    /// The note the last picture's change writes.
    note: usize,
    /// The program's frame in place of the framebuffer, by its name.
    frame: Option<(u64, Arc<Video>)>,
    /// Shown until the last change happens.
    leaving: Vec<Arc<Video>>,
}

pub struct Screen {
    io: Mmio,
    sor: u32,
    displayport: bool,
    pub timing: Timing,
    core: Mutex<Line>,
    window: SpinLock<Window>,
    notes: Dma,
    _tables: Video,
    /// What the kernel and PM draw into, and what is shown of it.
    drawn: Dma,
    shown: Arc<Video>,
    size: SpinLock<(u32, u32)>,
    pointer: Mutex<Option<Video>>,
    /// Where it was last put.
    pointer_at: AtomicU32,
    space: u64,
    channel: u64,
    commands: Dma,
    changes: SpinLock<Vec<[u32; 4]>>,
    /// Held while the channel is used, and to end it.
    copying: Mutex<()>,
    changed: Event,
    flips: AtomicU64,
    on: AtomicBool,
    /// The firmware's, for the end.
    before: SpinLock<Option<Framebuffer>>,
    engine: &'static Engine,
    /// Where checksums go, if the engine cannot be told each time.
    sums: Option<Video>,
}

/// `len` bytes of the copy channel's addresses at `va`, on `video` if not 0.
fn mapping(va: u64, len: u64, video: u64) -> NvidiaBind {
    NvidiaBind { va, len: len.next_multiple_of(PAGE as u64), pages: core::ptr::null(), n: 0, video, offset: 0, kind: 6, sparse: 0 }
}

fn stride(w: u32) -> u32 {
    (w * 4).next_multiple_of(256)
}

/// The timing for `p`'s monitor and, on DisplayPort, the link; `forced`
/// where nothing is attached.
fn choose(g: &mut Gsp, p: &Port, forced: Option<(u32, u32)>) -> Result<(Timing, bool, Option<Link>)> {
    if let Some((w, h)) = forced {
        let t = mode::known(w, h).ok_or_else(|| format!("no timing for {w}x{h}"))?;
        return Ok((t, false, None));
    }
    let m = mode::monitor(&p.edid).unwrap_or_default();
    if !p.output.displayport() {
        let most = if m.hdmi { MOST_HDMI } else { MOST_DVI };
        return Ok((m.best(|t| t.khz <= most).ok_or("no timing")?, m.hdmi, None));
    }
    // Awake, then what it can do.
    let _ = aux(g, CLIENT, &disp::aux_write(p.display, 0x600, &[1]));
    let abilities = aux(g, CLIENT, &disp::aux_read(p.display, 0, 16))?;
    // Repeaters on the way, as on a laptop's USB-C ports.
    let r = aux(g, CLIENT, &disp::aux_read(p.display, disp::REPEATERS_AT, 8)).unwrap_or_default();
    let (repeaters, rate, lanes) = disp::repeaters(&r);
    if repeaters != 0 {
        aux(g, CLIENT, &disp::aux_write(p.display, disp::REPEATERS_MODE, &[disp::REPEATERS_PASS]))?;
        aux(g, CLIENT, &disp::aux_write(p.display, disp::REPEATERS_MODE, &[disp::REPEATERS_TRAINED]))?;
    }
    let mut link = Link::best(&abilities).ok_or_else(|| format!("a link not understood: {abilities:x?}"))?;
    while repeaters != 0 && (rate != 0 && link.rate > rate || lanes != 0 && link.lanes > lanes) {
        link = link.worse().ok_or("no link for the repeaters")?;
    }
    loop {
        // The repeater next to the card first, the monitor last.
        let mut works = true;
        for target in (0..=repeaters).rev() {
            let q = disp::train_params(p.display, &link, target, target == 0 && disp::adjusts(&abilities));
            let (mut refused, mut why) = (0, 0);
            for _ in 0..3 {
                let (s, a) = g.control_anyway(CLIENT, COMMON, disp::TRAIN, &q)?;
                let again;
                (refused, (why, again)) = (s, disp::trained(&a).map_err(|e| format!("DisplayPort link: {e:?}"))?);
                // A panel that is not ready says when it will be.
                if s == 0 || again == 0 {
                    break;
                }
                time::sleep_ms(u64::from(again.min(1000)));
            }
            if refused != 0 || why != 0 {
                log!("nvgpu {}: DisplayPort, {} lanes at {} MHz, to {target}: refused {refused:#x}, error {why:#x}", g.name(), link.lanes, link.rate * 270);
                works = false;
                break;
            }
        }
        if works {
            let t = m.best(|t| link.carries(t)).ok_or("no timing the link carries")?;
            log!("nvgpu {}: DisplayPort: {} lanes at {} MHz, {repeaters} repeaters", g.name(), link.lanes, link.rate * 270);
            return Ok((t, false, Some(link)));
        }
        link = link.worse().ok_or("no DisplayPort link works")?;
    }
}

impl Screen {
    /// Light `p`: its monitor's best timing, a black picture.
    pub fn new(card: &Card, p: &Port, forced: Option<(u32, u32)>, s: &disp::Static) -> Result<Screen> {
        let r = Screen::light(card, p, forced, s);
        if r.is_err() {
            let _ = card.gsp().free(CLIENT, DEVICE, ROOT);
        }
        r
    }

    fn light(card: &Card, p: &Port, forced: Option<(u32, u32)>, s: &disp::Static) -> Result<Screen> {
        let e = |what: &'static str| move |e: i32| format!("{what}: error {e}");
        let own = (card.info.client, card.info.subdevice);
        let engine = evo::engine(card.family()).ok_or("no picture on this family")?;
        let sums = if engine.contexts { Some(card.piece(SUMS_SIZE, SUMS_SIZE).map_err(e("checksums"))?) } else { None };
        let mut g = card.gsp();
        let a = g.control(CLIENT, COMMON, disp::ASSIGN, &disp::about(p.display, disp::ASSIGN_SIZE))?;
        let sor = disp::assigned(&a, p.display).map_err(|_| "no output resource")?;
        let a = g.control(CLIENT, COMMON, disp::OUTPUT, &disp::about(p.display, disp::OUTPUT_SIZE))?;
        let output = disp::output(&a).map_err(|e| format!("output: {e:?}"))?;
        let (timing, hdmi, link) = choose(&mut g, p, forced)?;
        if !output.displayport() {
            g.control(CLIENT, COMMON, disp::HDMI_ABILITIES, &disp::about(p.display, 12))?;
            if hdmi {
                g.control(CLIENT, COMMON, disp::HDMI, &disp::hdmi_params(p.display))?;
            }
        }
        g.alloc(CLIENT, DEVICE, ROOT, engine.root, &[]).map_err(|e| format!("display engine: {e}"))?;
        let mut core = Line::new(&mut g, own, engine.core, 0)?;
        let mut window = Line::new(&mut g, own, engine.window, WINDOW)?;
        let mut position = Line::new(&mut g, own, engine.position, WINDOW)?;
        channel(&mut g, own, engine.cursor, HEAD, None)?;
        if let Some(l) = link {
            let how = l.stream(&timing).ok_or("a link too slow")?;
            let second = output.protocol == disp::DISPLAYPORT_B;
            g.control(CLIENT, COMMON, disp::STREAM, &disp::stream_params(HEAD, sor, second, l.enhanced, how))?;
        }
        drop(g);

        let bytes = u64::from(stride(timing.w)) * u64::from(timing.h);
        let (shown_name, shown) = card.keep(card.piece(bytes, 1 << 20).map_err(e("the picture's memory"))?);
        let tables = card.piece(2 * PAGE as u64 * 4, PAGE as u64).map_err(e("colour tables"))?;
        let input = tables.at() + 4 * PAGE as u64;
        for (at, t) in [(tables.at(), evo::output_table()), (input, evo::input_table())] {
            t.iter().enumerate().for_each(|(i, &v)| card.with_window(at + i as u64 * 4, |io, reg| io.w(reg, v)));
        }
        let notes = Dma::below(PAGE, LIMIT).ok_or("no memory")?;
        let commands = Dma::below(PAGE, LIMIT).ok_or("no memory")?;
        let drawn = Dma::below(bytes as usize, LIMIT).ok_or("no memory for the framebuffer")?;
        if let Some(sums) = &sums {
            const BOTH: &[u32] = &[0, 1 + WINDOW];
            let all = [
                Context { name: evo::ALL_VIDEO, channels: BOTH, system: false, at: 0, len: card.info.memory },
                Context { name: evo::NOTES, channels: BOTH, system: true, at: notes.addr(0), len: PAGE as u64 },
                Context { name: evo::SUMS, channels: &[0], system: false, at: sums.at(), len: SUMS_SIZE },
            ];
            card.display_memory(&evo::contexts(CLIENT, &all)).ok_or("the display engine has no memory")?;
        }
        let space = card.new_space().map_err(e("address space"))?;
        let pages = |d: &Dma| (0..d.len().div_ceil(PAGE)).map(|i| d.addr(i * PAGE)).collect::<Vec<u64>>();
        let bind = |va, len: u64, pages: &[u64], video| {
            card.bind(space, &mapping(va, len, video), pages)
        };
        bind(COMMANDS, PAGE as u64, &pages(&commands), 0).map_err(e("commands"))?;
        bind(DRAWN, bytes, &pages(&drawn), 0).map_err(e("framebuffer"))?;
        bind(SHOWN, bytes, &[], shown_name).map_err(e("picture"))?;
        let copier = card.new_channel(space, false).map_err(e("copy channel"))?;

        let io = card.io;
        if hdmi {
            io.w(evo::PACKET, io.r(evo::PACKET) & !1);
            evo::picture_packet(timing.number()).iter().zip([8, 0xc, 0x10, 0x14, 0x18]).for_each(|(&v, r)| io.w(evo::PACKET + r, v));
            io.w(evo::PACKET, io.r(evo::PACKET) | 1);
        }
        let (w, h) = (timing.w, timing.h);
        // The windows' owners first, on their own: Ada takes no window along in
        // the update that gives it to a head (error 0x25), and NVIDIA's driver
        // and nouveau do the same.
        let mut c = Commands::new(engine);
        c.begin(s.windows, s.heads, 4);
        c.core_update(notes.addr(0), 0);
        if !(core.send(&c) && until(2000, || evo::finished(r32(&notes, 0)))) {
            let state = core.state();
            core::mem::forget(notes);
            return Err(format!("the display engine does not take its set-up: core {state}"));
        }
        w32(&notes, 0, 0);
        let mut c = Commands::new(engine);
        c.head(&Head { head: HEAD, output: p.display, sor, protocol: output.protocol, timing, table: tables.at() });
        c.view(HEAD, w, h, &timing);
        c.core_update(notes.addr(0), 1 << WINDOW);
        let mut b = Commands::new(engine);
        b.window_begin(input);
        b.picture(w, h, stride(w));
        b.show(shown.at(), notes.addr(NOTE), true);
        let mut o = Commands::new(engine);
        o.at_origin();
        let sent = window.send(&b) && core.send(&c) && position.send(&o);
        let first = until(2000, || evo::finished(r32(&notes, 0)));
        let second = until(FRAME_MS, || evo::begun(r32(&notes, NOTE)));
        let state = format!("core {}, window {}, position {}", core.state(), window.state(), position.state());
        if !(sent && first && second) {
            // The engine may still write there.
            core::mem::forget(notes);
            return Err(format!("no picture: core {first}, window {second}; {state}; error {:08x}", io.r(0x61_1000)));
        }
        let hz = timing.millihertz();
        log!(
            "nvgpu {}: output {:#x} shows {w}x{h} at {}.{:03} Hz on SOR {sor} (protocol {}{}); {state}",
            card.name, p.display, hz / 1000, hz % 1000, output.protocol, if hdmi { ", HDMI" } else { "" }
        );
        Ok(Screen {
            io,
            sor,
            displayport: output.displayport(),
            timing,
            core: Mutex::new(core),
            window: SpinLock::new(Window { line: window, note: 1, frame: None, leaving: Vec::new() }),
            notes,
            _tables: tables,
            drawn,
            shown,
            size: SpinLock::new((w, h)),
            pointer: Mutex::new(None),
            pointer_at: AtomicU32::new(u32::MAX),
            space,
            channel: copier,
            commands,
            changes: SpinLock::new(Vec::new()),
            copying: Mutex::new(()),
            changed: Event::new().ok_or("no event")?,
            flips: AtomicU64::new(0),
            on: AtomicBool::new(true),
            before: SpinLock::new(None),
            engine,
            sums,
        })
    }

    pub fn is_on(&self) -> bool {
        self.on.load(Ordering::SeqCst)
    }

    pub fn size(&self) -> (u32, u32) {
        *self.size.lock()
    }

    // ---- The core channel ----

    /// Send the core's changes and wait until they are made.
    fn core(&self, f: impl FnOnce(&mut Commands), windows: u32, with: impl FnOnce() -> bool) -> bool {
        let mut line = self.core.lock();
        w32(&self.notes, 0, 0);
        let mut c = Commands::new(self.engine);
        f(&mut c);
        c.core_update(self.notes.addr(0), windows);
        with() && until(FRAME_MS, || line.send(&c)) && until(2 * FRAME_MS, || evo::finished(r32(&self.notes, 0)))
    }

    // ---- The window ----

    fn happened(&self, w: &mut Window) -> bool {
        let done = evo::begun(r32(&self.notes, w.note * NOTE));
        if done {
            w.leaving.clear();
        }
        done
    }

    /// Queue a picture; false if there is no room now.
    fn show(&self, w: &mut Window, at: u64, size: (u32, u32), stride: u32, core: bool) -> bool {
        let next = w.note % (NOTES - 1) + 1;
        w32(&self.notes, next * NOTE, 0);
        let mut c = Commands::new(self.engine);
        c.picture(size.0, size.1, stride);
        c.show(at, self.notes.addr(next * NOTE), core);
        let ok = w.line.send(&c);
        if ok {
            w.note = next;
        }
        ok
    }

    /// The frame `video` (named `name`) in place of the framebuffer, once
    /// the one before it is on the screen.
    pub fn flip(&self, name: u64, video: &Arc<Video>, stride: u32, w: u32, h: u32) -> bool {
        let Some(at) = video.one_piece() else { return false };
        if !self.is_on() || (w, h) != self.size() || stride % 64 != 0 || stride < w * 4 || u64::from(stride) * u64::from(h) > video.len() {
            return false;
        }
        until(FRAME_MS, || {
            let mut win = self.window.lock();
            let ready = self.happened(&mut win) && self.show(&mut win, at, (w, h), stride, false);
            if ready {
                let old = win.frame.replace((name, video.clone()));
                win.leaving.extend(old.map(|o| o.1));
                self.flips.fetch_add(1, Ordering::Relaxed);
            }
            ready
        })
    }

    pub fn flips(&self) -> u64 {
        self.flips.load(Ordering::Relaxed)
    }

    pub fn flipped(&self) -> u64 {
        self.window.lock().frame.as_ref().map_or(0, |f| f.0)
    }

    /// The framebuffer back; true if a frame was there. `now`: from the
    /// timer tick, no waiting.
    pub fn end_flip(&self, now: bool) -> bool {
        let size = self.size();
        let try_it = |w: &mut Window| {
            let done = w.frame.is_some() && self.show(w, self.shown.at(), size, stride(size.0), false);
            if done {
                let old = w.frame.take();
                w.leaving.extend(old.map(|o| o.1));
            }
            done
        };
        if now {
            return self.window.try_lock().is_some_and(|mut w| try_it(&mut w));
        }
        if self.window.lock().frame.is_none() {
            return false;
        }
        let mut done = false;
        until(FRAME_MS, || {
            let mut w = self.window.lock();
            done |= try_it(&mut w);
            w.frame.is_none()
        });
        done
    }

    /// When the last change happened, in the engine's nanoseconds.
    pub fn when(&self) -> Option<u64> {
        let mut w = self.window.lock();
        let at = w.note * NOTE;
        self.happened(&mut w).then(|| u64::from(r32(&self.notes, at + 8)) | u64::from(r32(&self.notes, at + 12)) << 32)
    }

    // ---- For the kernel ----

    pub fn modes(&self) -> Vec<(u32, u32)> {
        let own = (self.timing.w, self.timing.h);
        let mut v: Vec<_> = SIZES.into_iter().filter(|s| s.0 <= own.0 && s.1 <= own.1 && *s != own).collect();
        v.push(own);
        v
    }

    pub fn framebuffer(&self) -> Framebuffer {
        let (w, h) = self.size();
        Framebuffer { base: self.drawn.addr(0), size: self.drawn.len() as u64, width: w, height: h, stride: stride(w) / 4, format: FB_BGRX }
    }

    pub fn area(&self) -> (u64, u64) {
        (self.drawn.addr(0), self.drawn.len() as u64)
    }

    pub fn set_mode(&self, w: u32, h: u32) -> Option<Framebuffer> {
        let fits = w >= 320 && h >= 200 && w <= self.timing.w && h <= self.timing.h;
        if !self.is_on() || !fits {
            return None;
        }
        if (w, h) != self.size() {
            self.end_flip(false);
            // The head and the window change in the same frame.
            let window = || {
                until(FRAME_MS, || {
                    let mut win = self.window.lock();
                    self.happened(&mut win) && self.show(&mut win, self.shown.at(), (w, h), stride(w), true)
                })
            };
            if !self.core(|c| c.view(HEAD, w, h, &self.timing), 1 << WINDOW, window) {
                log!("nvgpu: {w}x{h} was not taken: core {}, window {}", self.core.lock().state(), self.window.lock().line.state());
                return None;
            }
            *self.size.lock() = (w, h);
        }
        self.update(0, 0, w, h);
        Some(self.framebuffer())
    }

    pub fn define_cursor(&self, card: &Card, w: u32, h: u32, hx: u32, hy: u32, pixels: &[u32]) -> bool {
        let side = w.max(h).next_power_of_two().max(32);
        if !self.is_on() || side > 256 || w == 0 || h == 0 || pixels.len() < (w * h) as usize {
            return false;
        }
        let Ok(v) = card.piece(u64::from(side * side * 4), PAGE as u64) else { return false };
        for (y, row) in pixels.chunks_exact(w as usize).take(h as usize).enumerate() {
            for (x, &p) in row.iter().enumerate() {
                card.with_window(v.at() + (y as u64 * u64::from(side) + x as u64) * 4, |io, reg| io.w(reg, p));
            }
        }
        let mut pointer = self.pointer.lock();
        let ok = self.core(|c| c.cursor(HEAD, v.at(), side, (hx.min(255), hy.min(255))), 0, || true);
        // The old one is free once the new one is shown; if that is not
        // known, it stays.
        let old = pointer.replace(v);
        if !ok {
            core::mem::forget(old);
        }
        ok
    }

    /// From the kernel's timer tick, whether it moved or not: what finds no
    /// room comes again with the next one.
    pub fn move_cursor(&self, x: u32, y: u32, visible: bool) {
        /// Beyond the right edge.
        const AWAY: u32 = 0x7f00;
        if self.is_on() {
            let r = evo::registers(self.engine.cursor, HEAD);
            let (x, y) = if visible { (x.min(AWAY), y.min(AWAY)) } else { (AWAY, AWAY) };
            let at = y << 16 | x;
            if self.pointer_at.load(Ordering::Relaxed) != at && self.io.r(r + evo::CURSOR_FREE) & 0x3f >= 4 {
                self.io.w(r + evo::CURSOR_AT, at);
                self.io.w(r + evo::CURSOR_UPDATE, 1);
                self.pointer_at.store(at, Ordering::Relaxed);
            }
        }
    }

    pub fn update(&self, x: u32, y: u32, w: u32, h: u32) -> bool {
        let Some(mut c) = self.changes.try_lock() else { return false };
        let new = [x, y, x.saturating_add(w), y.saturating_add(h)];
        if c.len() < MOST_CHANGES {
            c.push(new);
        } else {
            let all = c.drain(..).fold(new, |a, b| [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]);
            c.push(all);
        }
        drop(c);
        self.changed.signal();
        true
    }

    // ---- Copies ----

    /// Copy what changed; `to` another picture than the one shown.
    fn copy(&self, card: &Card, changes: &[[u32; 4]], to: u64) -> Result<()> {
        let (w, h) = self.size();
        let pitch = stride(w);
        let mut p = Push::default();
        for &[x0, y0, x1, y1] in changes {
            let (x1, y1) = (x1.min(w), y1.min(h));
            if x0 < x1 && y0 < y1 {
                let at = u64::from(y0) * u64::from(pitch) + u64::from(x0) * 4;
                p.copy_rectangle(DRAWN + at, to + at, (pitch, pitch), (x1 - x0) * 4, y1 - y0);
            }
        }
        if p.0.is_empty() {
            return Ok(());
        }
        assert!(p.0.len() * 4 <= PAGE);
        p.0.iter().enumerate().for_each(|(i, &v)| w32(&self.commands, i * 4, v));
        fence(Ordering::SeqCst);
        let f = card.submit(self.channel, &[NvidiaPush { va: COMMANDS, len: p.0.len() as u32 * 4, flags: 0 }]).map_err(|e| format!("copy: error {e}"))?;
        match card.wait(f, 2000) {
            Ok(true) if !card.dead(self.channel).unwrap_or(true) => Ok(()),
            r => Err(format!("copy: not done ({r:?})")),
        }
    }

    /// The screen's thread: until the screen goes dark.
    pub fn serve(&self, card: &Card) {
        while self.is_on() && !rs2_ddk::thread::stopping() {
            self.changed.wait(100);
            let _copying = self.copying.lock();
            if !self.is_on() {
                return;
            }
            let changes = core::mem::take(&mut *self.changes.lock());
            if let Err(e) = self.copy(card, &changes, SHOWN) {
                log!("nvgpu {}: the screen stands still: {e}", card.name);
                return;
            }
            self.happened(&mut self.window.lock());
        }
    }

    /// The kernel's screens and PM move here. In the size of the screen
    /// before if PM has begun with that one.
    pub fn take_over(&self) -> bool {
        let old = kernel::framebuffer();
        *self.before.lock() = old;
        kernel::display_framebuffer(&self.framebuffer())
            || old.is_some_and(|o| self.set_mode(o.width, o.height).is_some_and(|f| kernel::display_framebuffer(&f)))
    }

    /// No picture any more, before GSP-RM ends.
    pub fn dark(&self, card: &Card) {
        if !self.on.swap(false, Ordering::SeqCst) {
            return;
        }
        self.changed.signal();
        if let Some(b) = self.before.lock().take() {
            kernel::display_framebuffer(&b);
        }
        let hide = || {
            until(FRAME_MS, || {
                let mut c = Commands::new(self.engine);
                c.hide(true);
                self.window.lock().line.send(&c)
            })
        };
        let off = |c: &mut Commands| {
            c.no_cursor(HEAD);
            c.no_output(self.sor);
        };
        if !self.core(off, 1 << WINDOW, hide) {
            log!("nvgpu: the screen did not go dark: core {}", self.core.lock().state());
        }
        // GSP-RM does not end while there are channels.
        let copying = self.copying.lock();
        if let Err(e) = card.end_channel(self.channel).and_then(|()| card.end_space(self.space)) {
            log!("nvgpu {}: the screen's copies do not end: error {e}", card.name);
        }
        drop(copying);
        let (core, window) = (self.core.lock(), self.window.lock().line.idle());
        let mut g = card.gsp();
        for (class, instance) in [(self.engine.cursor, HEAD), (self.engine.position, WINDOW), (self.engine.window, WINDOW), (self.engine.core, 0)] {
            if let Err(e) = g.free(CLIENT, ROOT, class << 16 | instance) {
                log!("nvgpu {}: display channel {class:#x} (window idle: {window}): {e}", card.name);
            }
        }
        if let Err(e) = g.free(CLIENT, DEVICE, ROOT) {
            log!("nvgpu {}: display engine: {e}", card.name);
        }
        drop(core);
    }

    // ---- The trial ----

    /// Two pictures in turn: how long a frame takes, and whether what
    /// leaves the card is each time the picture it should be.
    pub fn trial(&self, card: &Card) -> Result<()> {
        const FLIPS: u32 = 120;
        let (w, h) = self.size();
        let bytes = u64::from(stride(w)) * u64::from(h);
        let (name, other) = card.keep(card.piece(bytes, 1 << 20).map_err(|e| format!("second picture: error {e}"))?);
        const OTHER: u64 = SHOWN + (1 << 30);
        card.bind(self.space, &mapping(OTHER, bytes, name), &[]).map_err(|e| format!("second picture: error {e}"))?;
        let all = [[0, 0, w, h]];
        let checksum = |what: &str| -> Result<u32> {
            let c = self.checksum(card)?;
            log!("nvgpu {}: {what}: checksum {c:08x}", card.name);
            Ok(c)
        };
        let black = checksum("black")?;
        self.paint(|x, y| (x * 255 / w) << 16 | (y * 255 / h) << 8 | (x ^ y) & 0xff);
        self.copy(card, &all, SHOWN)?;
        let first = checksum("a pattern")?;
        self.paint(|x, y| if (x / 64 + y / 64) & 1 == 0 { 0xff_ffff } else { 0x20_4080 });
        self.copy(card, &all, OTHER)?;
        if !self.flip(name, &other, stride(w), w, h) {
            return Err("the first flip was not taken".into());
        }
        let second = checksum("another, flipped to")?;
        self.end_flip(false);
        let back = checksum("the first again")?;
        if first != back || black == first || first == second || black == second {
            return Err("the checksums are not the pictures'".into());
        }

        let mut times = Vec::new();
        for i in 0..FLIPS {
            let ok = if i & 1 == 0 { self.flip(name, &other, stride(w), w, h) } else { self.end_flip(false) };
            if !ok || !until(FRAME_MS, || self.when().is_some()) {
                return Err(format!("flip {i} did not happen: window {}", self.window.lock().line.state()));
            }
            times.extend(self.when());
        }
        let long = times[times.len() - 1].wrapping_sub(times[0]) / u64::from(FLIPS - 1);
        let (least, most) = times.windows(2).map(|t| t[1].wrapping_sub(t[0])).fold((u64::MAX, 0), |(a, b), t| (a.min(t), b.max(t)));
        let want = 1_000_000_000_000 / u64::from(self.timing.millihertz());
        log!("nvgpu {}: {FLIPS} flips: {long} ns each ({least} to {most}), a frame is {want} ns", card.name);
        if long.abs_diff(want) > want / 100 {
            return Err("the flips do not keep the monitor's time".into());
        }

        // A size the head scales, and back.
        for (sw, sh) in [(1024, 768), (w, h)] {
            if self.set_mode(sw, sh).is_none() {
                return Err(format!("{sw}x{sh} was not taken"));
            }
            let _ = checksum(&format!("{sw}x{sh}"))?;
        }
        let pixels: Vec<u32> = (0..32 * 32).map(|i| if i % 3 == 0 { 0xffff_ffff } else { 0x8000_00ff }).collect();
        self.paint(|_, _| 0);
        self.copy(card, &all, SHOWN)?;
        if checksum("black again")? != black {
            return Err("black is not what it was".into());
        }
        if !self.define_cursor(card, 32, 32, 0, 0, &pixels) {
            return Err("the pointer was not taken".into());
        }
        let mut seen = Vec::new();
        let say = |what: &str| {
            time::sleep_ms(60);
            log!("nvgpu {}: pointer: {what}; free {:#x}", card.name, self.io.r(evo::registers(self.engine.cursor, HEAD) + evo::CURSOR_FREE));
            let _ = card.gsp().listen();
        };
        say("defined");
        self.move_cursor(100, 200, true);
        say("moved once");
        for i in 0..4 {
            self.move_cursor(100 + i, 200, true);
        }
        say("4 moves at once");
        for i in 0..200 {
            self.move_cursor(100 + i, 200, true);
        }
        say("200 moves at once");
        self.define_cursor(card, 32, 32, 9, 11, &[!0; 1024]);
        self.move_cursor(100, 200, true);
        say("another with a hot spot");
        for _ in 0..50 {
            self.move_cursor(100, 200, false);
            self.move_cursor(100, 200, true);
        }
        say("away and back 50 times");
        for (x, on) in [(100, true), (300, true), (100, true), (0, false)] {
            self.move_cursor(x, 200, on);
            time::sleep_ms(40);
            seen.push(checksum(if on { "a pointer" } else { "no pointer" })?);
        }
        if seen[0] == black || seen[0] == seen[1] || seen[0] != seen[2] || seen[3] != black {
            return Err("the pointer is not where it should be".into());
        }
        card.bind(self.space, &mapping(OTHER, bytes, 0), &[]).and_then(|()| card.end_video(name)).map_err(|e| format!("second picture's end: error {e}"))?;
        self.flips.store(0, Ordering::Relaxed);
        log!("nvgpu {}: THE SCREEN'S TRIAL IS PASSED", card.name);
        Ok(())
    }

    fn paint(&self, f: impl Fn(u32, u32) -> u32) {
        let (w, h) = self.size();
        for y in 0..h {
            for x in 0..w {
                w32(&self.drawn, (y * stride(w) + x * 4) as usize, f(x, y));
            }
        }
    }

    /// The checksum of what the output sends, the same for some frames.
    fn checksum(&self, card: &Card) -> Result<u32> {
        let (start, each, output) = evo::CHECKSUMS;
        // Room for all the engine may write.
        let new = match self.sums {
            Some(_) => None,
            None => Some(card.piece(SUMS_SIZE, SUMS_SIZE).map_err(|e| format!("checksums: error {e}"))?),
        };
        let at = new.as_ref().or(self.sums.as_ref()).ok_or("checksums: no memory")?.at();
        // Nothing of the last time.
        (0..start + 8 * each).step_by(4).for_each(|i| card.with_window(at + i as u64, |io, reg| io.w(reg, 0)));
        let frame = 1_000_000 / u64::from(self.timing.millihertz()) + 1;
        let from = (!self.displayport).then_some(self.sor);
        let began = self.core(|c| c.checksums(HEAD, from, Some(at)), 0, || true);
        time::sleep_ms(6 * frame);
        let ended = self.core(|c| c.checksums(HEAD, from, None), 0, || true);
        time::sleep_ms(2 * frame);
        let word = |i: usize| card.with_window(at + i as u64, |io, reg| io.r(reg));
        let all: Vec<u32> = (0..8).map(|i| word(start + i * each + output)).collect();
        if !began || !ended || word(0) & 1 == 0 {
            let r = format!("checksums: {began} {ended}, status {:08x}, {all:08x?}", word(0));
            core::mem::forget(new);
            return Err(r);
        }
        // The first may be of a frame half changed.
        if all[1] == 0 || all[1] != all[2] || all[2] != all[3] {
            return Err(format!("checksums differ from frame to frame: {all:08x?}"));
        }
        Ok(all[2])
    }
}

/// The kernel's display adapter.
pub struct Adapter(pub Arc<Card>, pub Arc<Screen>);

impl rs2_ddk::display::Display for Adapter {
    fn modes(&self) -> Vec<(u32, u32)> {
        self.1.modes()
    }
    fn set_mode(&self, w: u32, h: u32) -> Option<Framebuffer> {
        self.1.set_mode(w, h)
    }
    fn pm_area(&self) -> Option<(u64, u64)> {
        Some(self.1.area())
    }
    fn preferred(&self) -> Option<(u32, u32)> {
        Some((self.1.timing.w, self.1.timing.h))
    }
    const CURSOR: bool = true;
    fn define_cursor(&self, w: u32, h: u32, hx: u32, hy: u32, pixels: &[u32]) -> bool {
        self.1.define_cursor(&self.0, w, h, hx, hy, pixels)
    }
    fn move_cursor(&self, x: u32, y: u32, visible: bool) {
        self.1.move_cursor(x, y, visible)
    }
    const UPDATE: bool = true;
    fn update(&self, x: u32, y: u32, w: u32, h: u32) -> bool {
        self.1.update(x, y, w, h)
    }
}
