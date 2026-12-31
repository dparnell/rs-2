//! Commands for the display engine's channels on Blackwell: the core
//! channel (heads, outputs), a window's, and its position's. Numbers from
//! NVIDIA's open class headers clca7b.h, clca7d.h and clca7e.h; the order
//! as Linux's nouveau has it.

use alloc::vec::Vec;

use crate::mode::Timing;

/// The object the channels belong to.
pub const ROOT: u32 = 0xca70;
pub const CORE: u32 = 0xca7d;
pub const WINDOW: u32 = 0xca7e;
pub const POSITION: u32 = 0xca7b;
pub const CURSOR: u32 = 0xca7a;

/// Request to GSP-RM's own subdevice: where a channel's commands are.
pub const PUSH_BUFFER: u32 = 0x2080_0a58;
/// Its size, in bytes; the channels count in bytes too.
pub const PUSH_SIZE: usize = 4096;

/// A channel's registers.
pub fn registers(class: u32, instance: u32) -> u32 {
    instance * 0x1000
        + match class {
            CORE => 0x68_0000,
            WINDOW => 0x69_0000,
            POSITION => 0x6b_0000,
            _ => 0x6d_8000,
        }
}
pub const PUT: u32 = 0;
pub const GET: u32 = 4;
/// The cursor's, which has no commands.
/// How many more writes the pointer's channel has room for, in the low six
/// bits. One too many is an error, and GSP-RM does not end after that.
pub const CURSOR_FREE: u32 = 8;
pub const CURSOR_UPDATE: u32 = 0x200;
pub const CURSOR_AT: u32 = 0x208;

/// [`PUSH_BUFFER`]: commands in system memory at `at`; none for a cursor.
pub fn push_buffer_params(class: u32, instance: u32, at: Option<u64>) -> Vec<u8> {
    const SYSTEM: u32 = 1;
    const COHERENT: u32 = 3;
    let a = at.unwrap_or(0);
    let on = u32::from(at.is_some());
    let limit = if on != 0 { PUSH_SIZE as u32 - 1 } else { 0 };
    crate::disp::dwords(&[
        on * SYSTEM, 0, a as u32, (a >> 32) as u32, limit, 0, on, class, instance, on, on * COHERENT, 0, 1, 0,
    ])
}

/// The parameters of a channel's allocation.
pub fn channel_params(class: u32, instance: u32) -> Vec<u8> {
    // The last word is the subdevice's bit. A cursor: the instance, an
    // object, an address.
    let mut d = [0; 10];
    d[0] = instance;
    d[8] = 1;
    crate::disp::dwords(if class == CURSOR { &d[..4] } else { &d })
}

/// Tables of 1024 colours, each to itself: eight bytes an entry, after a
/// header.
pub const TABLE_SIZE: usize = 0x20 + 1025 * 8;
const TABLE_ENTRIES: u32 = 4 + 1024 + 1;
const DIRECT_10: u32 = 2 << 2;

fn table(f: impl Fn(u16) -> u16) -> Vec<u32> {
    let mut t = alloc::vec![0; 8];
    for i in (0..1024u32).chain([1023]) {
        let v = u32::from(f((i * 0xffff / 1023) as u16));
        t.extend([v | v << 16, v]);
    }
    t
}

/// For what goes out of a head.
pub fn output_table() -> Vec<u32> {
    table(|v| v)
}

/// For what a window reads, in half precision floating point.
pub fn input_table() -> Vec<u32> {
    table(half)
}

/// `v`/65536 as a half precision number.
fn half(v: u16) -> u16 {
    if v == 0 {
        return 0;
    }
    let up = v.leading_zeros() as u16;
    if up >= 14 {
        // Too small for the exponent; as good as nothing.
        return 0;
    }
    (14 - up) << 10 | (v << up << 1) >> 6
}

#[derive(Clone, Copy, Debug)]
pub struct Head {
    pub head: u32,
    pub output: u32,
    /// The output resource, and what it speaks.
    pub sor: u32,
    pub protocol: u32,
    pub timing: Timing,
    pub table: u64,
}

const VIDEO: u32 = 1 << 2;
const COHERENT: u32 = 3 << 2;
const ENABLE: u32 = 1;

fn hi(a: u64) -> u32 {
    (a >> 32) as u32
}

/// `w` x `h` made as large as `t` allows, in the same shape.
pub fn fit(w: u32, h: u32, t: &Timing) -> (u32, u32) {
    let (wide, high) = (u64::from(w) * u64::from(t.h), u64::from(h) * u64::from(t.w));
    if wide >= high {
        (t.w, ((high / u64::from(w)) as u32).clamp(1, t.h) & !1)
    } else {
        (((wide / u64::from(h)) as u32).clamp(1, t.w) & !1, t.h)
    }
}

#[derive(Default)]
pub struct Commands(pub Vec<u32>);

impl Commands {
    fn m(&mut self, method: u32, values: &[u32]) {
        self.0.push((values.len() as u32) << 18 | method);
        self.0.extend(values);
    }

    /// Back to the beginning.
    pub const JUMP: u32 = 1 << 29;

    // ---- The core channel ----

    /// Once: what each window and head may need, and whose each window is.
    pub fn begin(&mut self, windows: u32, heads: u32, sors: u32) {
        for i in (0..32).filter(|i| windows & 1 << i != 0) {
            let at = 0x1000 + i * 0x80;
            // Owner; formats; no rotated ones; the most pixels a line, a
            // table, two scaler taps; the same window in the hardware.
            self.m(at, &[i >> 1, 0xf, 0]);
            self.m(at + 0x10, &[0x7fff | 1 << 16 | 1 << 20, 1 << i]);
        }
        for i in 0..heads {
            let at = i * 0x800;
            // A cursor of 256, a table, scaling up, two taps.
            self.m(0x2030 + at, &[4 | 1 << 4 | 1 << 8 | 1 << 12]);
            self.m(0x2060 + at, &[1 << i]);
            self.m(0x6000 + i * 0x200, &[0]);
            self.no_cursor(i);
        }
        for i in 0..sors {
            self.no_output(i);
        }
    }

    pub fn no_output(&mut self, sor: u32) {
        self.m(0x300 + sor * 0x20, &[0]);
    }

    pub fn head(&mut self, h: &Head) {
        let (at, t) = (h.head * 0x800, &h.timing);
        // The engine counts from one step into the sync pulses.
        let part = |shown: u32, (a, b): (u32, u32), whole: u32| (b - a - 1, whole - a - 1, whole - a - 1 + shown);
        let x = part(t.w, t.hsync, t.whole_w);
        let y = part(t.h, t.vsync, t.whole_h);
        self.m(0x2064 + at, &[t.whole_h << 16 | t.whole_w, y.0 << 16 | x.0, y.1 << 16 | x.1, y.2 << 16 | x.2]);
        let hz = u64::from(t.khz) * 1000;
        let (low, high) = ((hz & 0x7fff_ffff) as u32, (hz >> 31) as u32);
        self.m(0x2008 + at, &[0]);
        self.m(0x200c + at, &[low]);
        self.m(0x2028 + at, &[low]);
        self.m(0x20c0 + at, &[high, high]);
        // RGB, full range; 8 bits a colour, no packet's window.
        self.m(0x2000 + at, &[0]);
        self.m(0x2004 + at, &[u32::from(!t.positive.0) << 2 | u32::from(!t.positive.1) << 3 | 4 << 4 | 0x3f << 26]);
        self.m(0x2014 + at, &[1 | 1 << 4]);
        self.m(0x2018 + at, &[0]);
        self.m(0x2020 + at, &[h.output]);
        self.m(0x2158 + at, &[hi(h.table), h.table as u32 | VIDEO | ENABLE]);
        self.m(0x2280 + at, &[1 | DIRECT_10 | TABLE_ENTRIES << 8, !0]);
        self.m(0x300 + h.sor * 0x20, &[1 << h.head | h.protocol << 8]);
    }

    /// The head shows `w` x `h` of the windows, scaled to the timing.
    pub fn view(&mut self, head: u32, w: u32, h: u32, t: &Timing) {
        let (ow, oh) = fit(w, h, t);
        self.m(0x204c + head * 0x800, &[h << 16 | w]);
        self.m(0x2058 + head * 0x800, &[oh << 16 | ow]);
    }

    pub fn no_cursor(&mut self, head: u32) {
        self.m(0x209c + head * 0x800, &[0xcf]);
        self.m(0x2178 + head * 0x800, &[0]);
    }

    /// The pointer: `side` (32, 64, 128 or 256) squared, in video memory.
    pub fn cursor(&mut self, head: u32, at: u64, side: u32, hot: (u32, u32)) {
        let o = head * 0x800;
        let size = side.trailing_zeros() - 5;
        self.m(0x2170 + o, &[hi(at)]);
        self.m(0x2178 + o, &[at as u32 | VIDEO | ENABLE]);
        // Its colours have their opacity in them; what is under it is
        // dimmed by it.
        self.m(0x209c + o, &[1 << 31 | 0xcf | size << 8 | hot.0 << 12 | hot.1 << 20, 0xff | 2 << 8 | 7 << 12]);
    }

    /// Checksums of what leaves `sor` (None: what a DisplayPort link is
    /// given, whose output makes none), written to video memory at `to`;
    /// or no more of them.
    pub fn checksums(&mut self, head: u32, sor: Option<u32>, to: Option<u64>) {
        let o = head * 0x800;
        match to {
            Some(a) => {
                self.m(0x2150 + o, &[hi(a), a as u32 | VIDEO | ENABLE]);
                self.m(0x2184 + o, &[0x20 | sor.map_or(0x30, |s| 0x50 + s) << 12]);
            }
            None => {
                self.m(0x2184 + o, &[0]);
                self.m(0x2154 + o, &[0]);
            }
        }
    }

    /// Make the core's changes, together with those of `windows`; then
    /// write to the 16 bytes at `notify`, in system memory.
    pub fn core_update(&mut self, notify: u64, windows: u32) {
        self.m(0x260, &[hi(notify), notify as u32 | COHERENT | ENABLE]);
        self.m(0x20c, &[1 << 12]);
        self.m(0x218, &[0, windows]);
        self.m(0x200, &[1]);
        self.m(0x20c, &[0]);
    }

    // ---- A window's channel ----

    /// Once: colours as they are, nothing seen through.
    pub fn window_begin(&mut self, table: u64) {
        const ONE: u32 = 0x1_0000;
        self.m(0x400, &[ONE, 0, 0, 0, 0, ONE, 0, 0, 0, 0, ONE, 0]);
        self.m(0x688, &[hi(table), table as u32 | VIDEO | ENABLE]);
        self.m(0x440, &[DIRECT_10 | TABLE_ENTRIES << 8]);
        self.m(0x2ec, &[255 << 4, 255, 0x11]);
        self.m(0x2f8, &[0xffff_0000; 4]);
    }

    /// The window's picture is `w` x `h` pixels, `stride` bytes a line.
    pub fn picture(&mut self, w: u32, h: u32, stride: u32) {
        let size = h << 16 | w;
        // X8R8G8B8.
        self.m(0x224, &[size, 0, 0xe6, stride >> 6]);
        self.m(0x290, &[0]);
        self.m(0x298, &[size]);
        self.m(0x2a4, &[size]);
    }

    /// Show the picture at `at` from the next frame on, and say so at
    /// `notify`; with the core channel's changes if `core`.
    pub fn show(&mut self, at: u64, notify: u64, core: bool) {
        self.m(0x658, &[hi(at)]);
        self.m(0x670, &[at as u32 | VIDEO | ENABLE]);
        // At most one picture a frame, changed between frames.
        self.m(0x308, &[1]);
        self.m(0x650, &[hi(notify), notify as u32 | COHERENT | ENABLE]);
        self.m(0x220, &[0]);
        self.m(0x370, &[u32::from(core), 0]);
        self.m(0x200, &[1]);
    }

    /// Nothing in the window.
    pub fn hide(&mut self, core: bool) {
        self.m(0x670, &[0]);
        self.m(0x308, &[0]);
        self.m(0x654, &[0]);
        self.m(0x370, &[u32::from(core), 0]);
        self.m(0x200, &[1]);
    }

    /// The position channel: the window begins at the top left.
    pub fn at_origin(&mut self) {
        self.m(0x208, &[0]);
        self.m(0x200, &[1]);
    }
}

/// What a notification's first word says, in its top bits.
pub fn begun(status: u32) -> bool {
    status >> 30 != 0
}
pub fn finished(status: u32) -> bool {
    status >> 30 == 2
}

/// The first of the checksums' entries, their size, and where the
/// output's is in one.
pub const CHECKSUMS: (usize, usize, usize) = (32, 32, 20);

/// HDMI's packet about the picture (its header and two parts of data),
/// for registers from [`PACKET`] on.
pub const PACKET: u32 = 0x6f_0000;
pub fn picture_packet(number: u8) -> [u32; 5] {
    let mut b = [0u8; 14];
    // RGB; the picture's own shape; the timing's number.
    b[2] = 8;
    b[4] = number;
    let head = [0x82u8, 2, 13];
    b[0] = 0u8.wrapping_sub(head.iter().chain(&b).fold(0, |a, b| a.wrapping_add(*b)));
    let w = |i: usize, n: usize| (0..n).fold(0, |a, j| a | u32::from(b[i + j]) << (8 * j));
    [0x0d_0282, w(0, 4), w(4, 3), w(7, 4), w(11, 3)]
}

/// A DisplayPort link: lanes, and the rate's code (270 MB/s a step and
/// lane... of 27 MHz symbols).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Link {
    pub lanes: u32,
    pub rate: u32,
    pub enhanced: bool,
}

impl Link {
    /// The best a monitor's first registers offer.
    pub fn best(r: &[u8]) -> Option<Link> {
        let lanes = u32::from(*r.get(2)? & 0x1f);
        let rate = u32::from(r[1]).min(0x1e);
        (matches!(lanes, 1 | 2 | 4) && matches!(rate, 0x06 | 0x0a | 0x14 | 0x1e)).then_some(Link { lanes, rate, enhanced: r[2] & 0x80 != 0 })
    }

    /// The next to try when this one does not work.
    pub fn worse(self) -> Option<Link> {
        let rate = match self.rate {
            0x1e => 0x14,
            0x14 => 0x0a,
            0x0a => 0x06,
            _ if self.lanes > 1 => return Some(Link { lanes: self.lanes / 2, ..self }),
            _ => return None,
        };
        Some(Link { rate, ..self })
    }

    fn symbols(&self) -> u64 {
        u64::from(self.rate) * 27_000_000
    }

    pub fn carries(&self, t: &Timing) -> bool {
        self.stream(t).is_some()
    }

    /// How the picture is packed on the link: the watermark, and symbols
    /// in the horizontal and vertical blanking.
    pub fn stream(&self, t: &Timing) -> Option<(u32, u32, u32)> {
        const DEPTH: u64 = 24;
        const F: u64 = 100_000;
        const UNIT: u64 = 64;
        let (clock, rate, lanes) = (u64::from(t.khz) * 1000, self.symbols(), u64::from(self.lanes));
        let (w, whole) = (u64::from(t.w), u64::from(t.whole_w));
        if clock * DEPTH >= 8 * rate * lanes || w <= 60 {
            return None;
        }
        let ratio = clock * DEPTH * F / (8 * rate * lanes);
        let mark = 2 + (2 * (DEPTH * F / (8 * lanes)) + ratio * UNIT * (F - ratio) / F) / F;
        if mark > 39 || mark > w * DEPTH / (8 * lanes) {
            return None;
        }
        let extra = (lanes - w % lanes) % lanes * DEPTH;
        let bits = 24 * lanes * (1 + u64::from(self.enhanced)) + 96 + extra;
        let least = bits * F / (8 * lanes) * clock / rate / F + 12;
        let room = (whole - w).checked_sub(least)?;
        let horizontal = (room * rate / clock).saturating_sub(4 + match lanes { 1 => 9, 2 => 6, _ => 3 });
        let vertical = ((w - 40) * rate / clock).saturating_sub(1 + match lanes { 1 => 39, 2 => 21, _ => 12 });
        Some((mark.max(20) as u32, horizontal as u32, vertical as u32))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mode::known;

    #[test]
    fn head() {
        let t = known(1920, 1080).unwrap();
        let mut c = Commands::default();
        c.head(&Head { head: 1, output: 0x400, sor: 2, protocol: 1, timing: t, table: 0x1_0000_2000 });
        assert_eq!(c.0[..5], [4 << 18 | 0x2864, 1125 << 16 | 2200, 4 << 16 | 43, 40 << 16 | 191, 1120 << 16 | 2111]);
        assert_eq!(c.0[c.0.len() - 2..], [1 << 18 | 0x340, 0x102]);
        assert!(c.0.windows(3).any(|w| w == [2 << 18 | 0x2958, 1, 0x2005]));
        // Every command fits in the buffer with the next beside it.
        c.begin(0xff, 4, 4);
        assert!(c.0.len() * 4 < PUSH_SIZE / 2);
    }

    #[test]
    fn sizes() {
        let t = known(1920, 1080).unwrap();
        assert_eq!(fit(1920, 1080, &t), (1920, 1080));
        assert_eq!(fit(1024, 768, &t), (1440, 1080));
        assert_eq!(fit(2560, 1080, &t), (1920, 810));
    }

    #[test]
    fn tables() {
        assert_eq!((half(0), half(0x8000), half(0x4000), half(0xffff)), (0, 0x3800, 0x3400, 0x3bff));
        let t = output_table();
        assert_eq!((t.len() * 4, t[8], t[t.len() - 1]), (TABLE_SIZE, 0, 0xffff));
        assert!(input_table()[8..].windows(4).all(|w| w[0] <= w[2]));
    }

    #[test]
    fn packets() {
        let p = picture_packet(16);
        let sum = p.iter().flat_map(|w| w.to_le_bytes()).fold(0u8, |a, b| a.wrapping_add(b));
        assert_eq!((sum, p[0], p[2]), (0, 0x0d0282, 16));
        let b = push_buffer_params(CORE, 0, Some(0x1_2345_6000));
        assert_eq!((b.len(), b[36], b[40]), (56, 1, 3));
        assert_eq!(channel_params(WINDOW, 3).len(), 40);
    }

    #[test]
    fn links() {
        let mut r = [0x14, 0x1e, 0xc4];
        let l = Link::best(&r).unwrap();
        assert_eq!(l, Link { lanes: 4, rate: 0x1e, enhanced: true });
        let t = known(1920, 1080).unwrap();
        let (mark, h, v) = l.stream(&t).unwrap();
        assert!((20..40).contains(&mark) && h > 0 && v > 9000, "{mark} {h} {v}");
        r[1] = 6;
        r[2] = 1;
        assert!(!Link::best(&r).unwrap().carries(&t));
        let steps = core::iter::successors(Some(l), |l| l.worse()).count();
        assert_eq!(steps, 6);
        r[1] = 7;
        assert_eq!(Link::best(&r), None);
    }
}
