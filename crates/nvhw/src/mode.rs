//! What a monitor can show: timings, and the ones its EDID lists.

use alloc::vec::Vec;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Timing {
    pub khz: u32,
    pub w: u32,
    pub h: u32,
    /// Pixels a line and lines a frame, with the blanking.
    pub whole_w: u32,
    pub whole_h: u32,
    /// Where the sync pulses begin and end.
    pub hsync: (u32, u32),
    pub vsync: (u32, u32),
    /// The pulses are positive.
    pub positive: (bool, bool),
}

const fn t(khz: u32, h: [u32; 4], v: [u32; 4], positive: bool) -> Timing {
    let ([w, hs, he, hw], [l, vs, ve, vw]) = (h, v);
    Timing { khz, w, h: l, whole_w: hw, whole_h: vw, hsync: (hs, he), vsync: (vs, ve), positive: (positive, positive) }
}

/// The timings of CTA-861 a desktop is good on, by their number.
const CTA: &[(u8, Timing)] = &[
    (1, t(25_175, [640, 656, 752, 800], [480, 490, 492, 525], false)),
    (4, t(74_250, [1280, 1390, 1430, 1650], [720, 725, 730, 750], true)),
    (16, t(148_500, [1920, 2008, 2052, 2200], [1080, 1084, 1089, 1125], true)),
    (63, t(297_000, [1920, 2008, 2052, 2200], [1080, 1084, 1089, 1125], true)),
    (95, t(297_000, [3840, 4016, 4104, 4400], [2160, 2168, 2178, 2250], true)),
    (97, t(594_000, [3840, 4016, 4104, 4400], [2160, 2168, 2178, 2250], true)),
];

/// For a monitor that says nothing (VESA's own).
pub const SAFE: Timing = t(65_000, [1024, 1048, 1184, 1344], [768, 771, 777, 806], false);

impl Timing {
    /// Frames a second, in thousandths.
    pub fn millihertz(&self) -> u32 {
        (u64::from(self.khz) * 1_000_000 / (u64::from(self.whole_w) * u64::from(self.whole_h)).max(1)) as u32
    }

    /// Whether the card's registers can hold it, and it is one at all.
    pub fn sound(&self) -> bool {
        let part = |shown: u32, (a, b): (u32, u32), whole: u32| shown >= 64 && a >= shown && b > a && whole >= b && whole < 1 << 15;
        self.khz >= 10_000 && self.khz < 4_000_000 && part(self.w, self.hsync, self.whole_w) && part(self.h, self.vsync, self.whole_h)
    }

    /// CTA-861's number for it, 0 without one.
    pub fn number(&self) -> u8 {
        CTA.iter().find(|c| c.1 == *self).map_or(0, |c| c.0)
    }
}

/// The well-known timing of this size, the slowest there is.
pub fn known(w: u32, h: u32) -> Option<Timing> {
    CTA.iter().map(|c| c.1).chain([SAFE]).find(|t| (t.w, t.h) == (w, h))
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Monitor {
    /// The fewest and the most frames a second it takes; 0, 0: not said.
    pub rates: (u32, u32),
    /// The best one first, as far as the monitor says.
    pub timings: Vec<Timing>,
    /// It takes HDMI's packets, not DVI only.
    pub hdmi: bool,
    pub name: Vec<u8>,
}

fn sum(b: &[u8]) -> u8 {
    b.iter().fold(0, |a, b| a.wrapping_add(*b))
}

/// A detailed timing of 18 bytes; none if it is something else.
fn detailed(d: &[u8]) -> Option<Timing> {
    let v = |i: usize| u32::from(d[i]);
    let khz = (v(0) | v(1) << 8) * 10;
    // Interlaced ones are not for this.
    if khz == 0 || d[17] & 0x80 != 0 {
        return None;
    }
    let (w, blank) = (v(2) | (v(4) & 0xf0) << 4, v(3) | (v(4) & 0xf) << 8);
    let (h, vblank) = (v(5) | (v(7) & 0xf0) << 4, v(6) | (v(7) & 0xf) << 8);
    let front = v(8) | (v(11) & 0xc0) << 2;
    let width = v(9) | (v(11) & 0x30) << 4;
    let vfront = v(10) >> 4 | (v(11) & 0xc) << 2;
    let vwidth = v(10) & 0xf | (v(11) & 3) << 4;
    let separate = d[17] & 0x18 == 0x18;
    Some(Timing {
        khz,
        w,
        h,
        whole_w: w + blank,
        whole_h: h + vblank,
        hsync: (w + front, w + front + width),
        vsync: (h + vfront, h + vfront + vwidth),
        positive: (separate && d[17] & 2 != 0, separate && d[17] & 4 != 0),
    })
    .filter(Timing::sound)
}

/// DisplayID's detailed timing of 20 bytes, `unit` kHz a step.
fn display_id(d: &[u8], unit: u32) -> Option<(Timing, bool)> {
    let v = |i: usize| u32::from(d[i]) | u32::from(d[i + 1]) << 8;
    let khz = (v(0) | u32::from(d[2]) << 16).checked_add(1)?.checked_mul(unit)?;
    if d[3] & 0x10 != 0 {
        return None;
    }
    let one = |i: usize| (v(i) & 0x7fff) + 1;
    let (w, h) = (v(4) + 1, v(12) + 1);
    let (hs, vs) = (w + one(8), h + one(16));
    let r = Timing {
        khz,
        w,
        h,
        whole_w: w + v(6) + 1,
        whole_h: h + v(14) + 1,
        hsync: (hs, hs + v(10) + 1),
        vsync: (vs, vs + v(18) + 1),
        positive: (d[9] & 0x80 != 0, d[17] & 0x80 != 0),
    };
    r.sound().then_some((r, d[3] & 0x80 != 0))
}

impl Monitor {
    /// Whether it takes this many frames a second. Its list may
    /// have slower ones all the same, as 4K at 30 Hz.
    fn takes(&self, t: &Timing) -> bool {
        let (least, most) = self.rates;
        most == 0 || (least.saturating_sub(1) * 1000..=(most + 1) * 1000).contains(&t.millihertz())
    }

    /// The timing for it, of those that can be sent: its own size (its
    /// first choice's) with the most frames, also fewer than it says it
    /// takes; or else the largest picture it takes; or any.
    pub fn best(&self, sent: impl Fn(&Timing) -> bool) -> Option<Timing> {
        let most = |good: &dyn Fn(&Timing) -> bool| self.timings.iter().filter(|t| sent(t) && good(t)).max_by_key(|t| (t.w * t.h, self.takes(t), t.millihertz()));
        let own = self.timings.first().map(|t| (t.w, t.h));
        let first = self.timings.first().filter(|t| sent(t) && self.takes(t));
        let found = first.or_else(|| most(&|t| Some((t.w, t.h)) == own)).or_else(|| most(&|t| self.takes(t))).or_else(|| most(&|_| true));
        found.copied().or_else(|| sent(&SAFE).then_some(SAFE))
    }
}

/// What the EDID `b` says; nothing if it is not one. Blocks with a wrong
/// sum are left out.
pub fn monitor(b: &[u8]) -> Option<Monitor> {
    let base = b.get(..128)?;
    if base[..8] != [0, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0] || sum(base) != 0 {
        return None;
    }
    let mut m = Monitor::default();
    let mut best = Vec::new();
    for d in base[54..126].chunks_exact(18) {
        if d[..4] == [0, 0, 0, 0xfc] {
            m.name = d[5..].iter().copied().take_while(|c| *c != b'\n').filter(|c| (32..127).contains(c)).collect();
        }
        if d[..4] == [0, 0, 0, 0xfd] {
            let more = |bit: u8| if d[4] & bit != 0 { 255 } else { 0 };
            m.rates = (u32::from(d[5]) + more(1), u32::from(d[6]) + more(2));
        }
        m.timings.extend(detailed(d));
    }
    for x in b[128..].chunks_exact(128).filter(|x| sum(x) == 0) {
        match x[0] {
            2 => cta(x, &mut m),
            0x70 => {
                let end = 5 + usize::from(x[2]).min(121);
                let mut at = 5;
                while at + 3 <= end && x[at] | x[at + 2] != 0 {
                    let next = at + 3 + usize::from(x[at + 2]);
                    if next > end {
                        break;
                    }
                    let unit = match x[at] {
                        3 => 10,
                        0x22 => 1,
                        _ => 0,
                    };
                    if unit != 0 {
                        for (t, preferred) in x[at + 3..next].chunks_exact(20).filter_map(|d| display_id(d, unit)) {
                            if preferred { best.push(t) } else { m.timings.push(t) }
                        }
                    }
                    at = next;
                }
            }
            _ => {}
        }
    }
    best.append(&mut m.timings);
    for t in best {
        if !m.timings.contains(&t) {
            m.timings.push(t);
        }
    }
    Some(m)
}

fn cta(x: &[u8], m: &mut Monitor) {
    let details = usize::from(x[2]);
    let mut at = 4;
    while at < details.min(127) {
        let (tag, len) = (x[at] >> 5, usize::from(x[at] & 0x1f));
        let Some(d) = x[..127].get(at + 1..at + 1 + len) else { break };
        match tag {
            2 => {
                for v in d {
                    // The top bit marks a native one, of the first 64.
                    let n = if (129..=192).contains(v) { v & 0x7f } else { *v };
                    m.timings.extend(CTA.iter().find(|c| c.0 == n).map(|c| c.1));
                }
            }
            3 if d.starts_with(&[0x03, 0x0c, 0x00]) => m.hdmi = true,
            _ => {}
        }
        at += 1 + len;
    }
    if details >= 4 {
        for d in x[details.min(127)..127].chunks_exact(18) {
            m.timings.extend(detailed(d));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 1920x1080 at 60, as monitors write it.
    const FULL_HD: [u8; 18] = [0x02, 0x3a, 0x80, 0x18, 0x71, 0x38, 0x2d, 0x40, 0x58, 0x2c, 0x45, 0, 0, 0, 0, 0, 0, 0x1e];

    fn close(b: &mut [u8]) {
        b[127] = 0u8.wrapping_sub(sum(&b[..127]));
    }

    fn edid() -> Vec<u8> {
        let mut b = alloc::vec![0; 128];
        b[..8].copy_from_slice(&[0, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0]);
        b[54..72].copy_from_slice(&FULL_HD);
        b[72..77].copy_from_slice(&[0, 0, 0, 0xfc, 0]);
        b[77..90].copy_from_slice(b"Test 24\n     ");
        close(&mut b);
        b
    }

    #[test]
    fn base() {
        let m = monitor(&edid()).unwrap();
        assert_eq!(m.timings, [known(1920, 1080).unwrap()]);
        assert_eq!((m.timings[0].millihertz(), m.timings[0].number()), (60_000, 16));
        assert_eq!((&m.name[..], m.hdmi), (&b"Test 24"[..], false));
        let mut bad = edid();
        bad[60] ^= 1;
        assert_eq!(monitor(&bad), None);
        assert_eq!(monitor(&[0; 100]), None);
    }

    #[test]
    fn extensions() {
        let mut b = edid();
        let mut x = alloc::vec![0u8; 128];
        x[..12].copy_from_slice(&[2, 3, 12, 0, 0x42, 0x90, 97, 0x65, 0x03, 0x0c, 0, 0]);
        close(&mut x);
        b.extend(&x);
        // 2560x1440 at 165 in a DisplayID block, preferred.
        let mut d = alloc::vec![0u8; 128];
        d[..8].copy_from_slice(&[0x70, 0x12, 23, 0, 0, 3, 0, 20]);
        let w = |v: u32| (v as u16 - 1).to_le_bytes();
        d[8..11].copy_from_slice(&(69_830u32 - 1).to_le_bytes()[..3]);
        d[11] = 0x80;
        for (i, v) in [2560, 160, 48, 32, 1440, 85, 3, 5].into_iter().enumerate() {
            d[12 + i * 2..14 + i * 2].copy_from_slice(&w(v));
        }
        d[17] |= 0x80;
        close(&mut d);
        b.extend(&d);
        let m = monitor(&b).unwrap();
        assert!(m.hdmi);
        let sizes: Vec<_> = m.timings.iter().map(|t| (t.w, t.h, t.millihertz() / 1000)).collect();
        assert_eq!(sizes, [(2560, 1440, 168), (1920, 1080, 60), (3840, 2160, 60)]);
        assert_eq!((m.timings[0].hsync, m.timings[0].vsync, m.timings[0].positive), ((2608, 2640), (1443, 1448), (true, false)));
    }

    /// No made-up block does harm.
    #[test]
    fn garbage() {
        let mut seed = 1u32;
        for _ in 0..20_000 {
            let mut b = edid();
            let mut x = [0u8; 128];
            for v in &mut x {
                seed = seed.wrapping_mul(0x9e37_79b1).rotate_left(7) ^ 0x55;
                *v = (seed >> 9) as u8;
            }
            x[0] = if seed & 1 == 0 { 2 } else { 0x70 };
            close(&mut x);
            b.extend(x);
            assert!(monitor(&b).unwrap().timings.iter().all(Timing::sound));
        }
    }

    /// A 4K monitor that lists 4K at 30 Hz, and takes 48 and more.
    #[test]
    fn rates() {
        let k = |w, h, n: u8| CTA.iter().find(|c| c.0 == n && (c.1.w, c.1.h) == (w, h)).unwrap().1;
        let (uhd, slow, full, wide) = (k(3840, 2160, 97), k(3840, 2160, 95), k(1920, 1080, 16), Timing { khz: 241_500, w: 2560, h: 1440, whole_w: 2720, whole_h: 1481, ..Default::default() });
        let m = Monitor { rates: (48, 240), timings: alloc::vec![uhd, slow, full, wide], ..Default::default() };
        assert_eq!(m.best(|_| true), Some(uhd));
        assert_eq!(m.best(|t| t.khz < 300_000), Some(slow));
        assert_eq!(m.best(|t| t.khz < 290_000), Some(wide));
        assert_eq!(m.best(|t| t.khz < 200_000), Some(full));
        assert_eq!(Monitor::default().best(|_| true), Some(SAFE));
        assert_eq!(m.best(|_| false), None);
    }
}
