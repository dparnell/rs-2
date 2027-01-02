//! The USB Video Class (1.0, 1.1 and 1.5): cameras that stream Motion JPEG
//! or uncompressed pictures.
//!
//! A camera is a VideoControl interface (its units: the camera terminal
//! with exposure and focus, the processing unit with brightness and so on)
//! and a VideoStreaming interface, whose class descriptors list formats
//! (Motion JPEG, YUY2, ...) and for each the sizes and rates. A format is
//! negotiated with a block of parameters ([`Probe`]); then pictures come on
//! the streaming interface's isochronous or bulk endpoint, cut into
//! payloads with a header each ([`Assembler`]).

use alloc::vec::Vec;

use crate::device::{self, Mode, INTERVALS};
use crate::{GREY, I420, MJPG, NV12, UYVY, YUY2};

pub const CLASS_VIDEO: u8 = 0x0e;
pub const SUBCLASS_CONTROL: u8 = 1;
pub const SUBCLASS_STREAMING: u8 = 2;

const DESC_CONFIG: u8 = 2;
const DESC_INTERFACE: u8 = 4;
const DESC_ENDPOINT: u8 = 5;
const DESC_ASSOCIATION: u8 = 0x0b;
const DESC_CS_INTERFACE: u8 = 0x24;
const DESC_SS_COMPANION: u8 = 0x30;

// VideoControl descriptors.
const VC_HEADER: u8 = 1;
const VC_INPUT_TERMINAL: u8 = 2;
const VC_PROCESSING_UNIT: u8 = 5;
/// Input terminal type: a camera's sensor.
const ITT_CAMERA: u16 = 0x0201;
// VideoStreaming descriptors.
const VS_FORMAT_UNCOMPRESSED: u8 = 4;
const VS_FRAME_UNCOMPRESSED: u8 = 5;
const VS_FORMAT_MJPEG: u8 = 6;
const VS_FRAME_MJPEG: u8 = 7;

// Class requests, and the selectors of a streaming interface.
pub const SET_CUR: u8 = 0x01;
pub const GET_CUR: u8 = 0x81;
pub const GET_MIN: u8 = 0x82;
pub const GET_MAX: u8 = 0x83;
pub const GET_RES: u8 = 0x84;
pub const GET_DEF: u8 = 0x87;
pub const VS_PROBE: u8 = 1;
pub const VS_COMMIT: u8 = 2;

/// Sizes a camera may list, and the largest picture taken.
const MODES_MAX: usize = 256;
const PICTURE_MAX: usize = 64 << 20;

/// An endpoint of a streaming interface, with the setting it belongs to
/// (the fields of `rs2_ddk::UsbStream`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Setting {
    pub alternate: u8,
    pub endpoint: u8,
    pub attributes: u8,
    pub interval: u8,
    pub burst: u8,
    pub companion: u8,
    pub max_packet: u16,
    pub bytes_per_interval: u16,
}

impl Setting {
    pub fn isochronous(&self) -> bool {
        self.attributes & 3 == 1
    }

    /// Bytes per service interval.
    pub fn bytes(&self) -> u32 {
        let mps = (self.max_packet & 0x7ff) as u32;
        if self.bytes_per_interval != 0 {
            self.bytes_per_interval as u32
        } else {
            mps * ((self.max_packet >> 11 & 3) as u32 + 1) * (self.burst as u32 + 1)
        }
    }
}

/// A size of a format, as the camera numbers them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    pub format_index: u8,
    pub frame_index: u8,
    pub mode: Mode,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Camera {
    /// bcdUVC.
    pub version: u16,
    /// Interface numbers.
    pub control: u8,
    pub streaming: u8,
    /// A string with the function's name (0: none).
    pub name: u8,
    /// Unit numbers and the controls they have (0: no such unit).
    pub terminal: u8,
    pub terminal_controls: u32,
    pub processing: u8,
    pub processing_controls: u32,
    pub frames: Vec<Frame>,
    pub settings: Vec<Setting>,
}

fn le16(b: &[u8], at: usize) -> u16 {
    b.get(at..at + 2).map_or(0, |x| u16::from_le_bytes([x[0], x[1]]))
}

fn le32(b: &[u8], at: usize) -> u32 {
    b.get(at..at + 4).map_or(0, |x| u32::from_le_bytes([x[0], x[1], x[2], x[3]]))
}

/// The descriptors of a configuration, one after another.
fn descriptors(d: &[u8]) -> impl Iterator<Item = &[u8]> {
    let mut at = 0;
    core::iter::from_fn(move || {
        let len = *d.get(at)? as usize;
        let x = d.get(at..at + len).filter(|x| x.len() >= 2)?;
        at += len;
        Some(x)
    })
}

/// Whether a configuration has a camera. Does not allocate.
pub fn is_camera(config: &[u8]) -> bool {
    config.get(1) == Some(&DESC_CONFIG)
        && descriptors(config).any(|x| x[1] == DESC_INTERFACE && x.len() >= 9 && (x[5], x[6]) == (CLASS_VIDEO, SUBCLASS_CONTROL))
}

/// A unit's bmControls.
fn controls(x: &[u8], size_at: usize) -> u32 {
    let n = x.get(size_at).map_or(0, |&n| n as usize).min(4);
    (0..n).map(|i| (x.get(size_at + 1 + i).copied().unwrap_or(0) as u32) << (8 * i)).sum()
}

/// The pixel format of an uncompressed format's GUID.
fn guid_format(g: &[u8]) -> Option<u32> {
    // The rest of the GUID is that of every FOURCC media type.
    match g.get(..4)? {
        b"YUY2" => Some(YUY2),
        b"UYVY" => Some(UYVY),
        b"NV12" => Some(NV12),
        b"I420" => Some(I420),
        // D3DFMT_L8 (infrared cameras for Windows Hello).
        b"GREY" | b"Y800" | b"Y8  " | [50, 0, 0, 0] => Some(GREY),
        _ => None,
    }
}

/// The intervals of a frame descriptor, the default first.
fn intervals(x: &[u8]) -> Vec<u32> {
    let default = le32(x, 21);
    let mut v = Vec::new();
    let mut add = |i: u32| {
        if i != 0 && !v.contains(&i) && v.len() < INTERVALS {
            v.push(i);
        }
    };
    add(default);
    match x[25] {
        // Any from min to max: the usual rates among them.
        0 => {
            let (min, max) = (le32(x, 26), le32(x, 30));
            for fps in [60u32, 50, 30, 25, 24, 20, 15, 10, 5] {
                let i = 10_000_000 / fps;
                if (min..=max).contains(&i) {
                    add(i);
                }
            }
        }
        n => (0..n as usize).for_each(|k| add(le32(x, 26 + 4 * k))),
    }
    v
}

/// The cameras of a configuration (a laptop's device may have an infrared
/// one besides).
pub fn cameras(config: &[u8]) -> Vec<Camera> {
    let mut out: Vec<Camera> = Vec::new();
    if !is_camera(config) {
        return out;
    }
    // Which camera a streaming interface is of: its control interface's
    // header lists it.
    let mut listed: Vec<(u8, usize)> = Vec::new();
    // (class, subclass), number and alternate setting of the interface.
    let mut cur = ((0, 0), 0, 0);
    let mut of: Option<usize> = None;
    let mut format: Option<(u8, u32)> = None;
    let mut association: Option<(u8, u8)> = None;
    for x in descriptors(config) {
        match (x[1], cur.0) {
            (DESC_ASSOCIATION, _) if x.len() >= 8 => association = Some((x[2], x[7])),
            (DESC_INTERFACE, _) if x.len() >= 9 => {
                cur = ((x[5], x[6]), x[2], x[3]);
                format = None;
                of = None;
                if cur.0 == (CLASS_VIDEO, SUBCLASS_CONTROL) && x[3] == 0 {
                    let name = association.filter(|a| a.0 == x[2] && a.1 != 0).map_or(x[8], |a| a.1);
                    out.push(Camera { control: x[2], name, ..Default::default() });
                    of = Some(out.len() - 1);
                } else if cur.0 == (CLASS_VIDEO, SUBCLASS_STREAMING) {
                    of = listed.iter().find(|l| l.0 == x[2]).map(|l| l.1);
                    if let Some(c) = of {
                        // (One with several streams: the first.)
                        if out[c].streaming == 0 {
                            out[c].streaming = x[2];
                        } else if out[c].streaming != x[2] {
                            of = None;
                        }
                    }
                }
            }
            (DESC_CS_INTERFACE, (CLASS_VIDEO, SUBCLASS_CONTROL)) if x.len() >= 3 => {
                let Some(n) = of else { continue };
                let c = &mut out[n];
                match x[2] {
                    VC_HEADER if x.len() >= 12 => {
                        c.version = le16(x, 3);
                        listed.extend(x[12..].iter().take(x[11] as usize).map(|&i| (i, n)));
                    }
                    VC_INPUT_TERMINAL if x.len() >= 15 && le16(x, 4) == ITT_CAMERA => {
                        c.terminal = x[3];
                        c.terminal_controls = controls(x, 14);
                    }
                    VC_PROCESSING_UNIT if x.len() >= 8 => {
                        c.processing = x[3];
                        c.processing_controls = controls(x, 7);
                    }
                    _ => {}
                }
            }
            (DESC_CS_INTERFACE, (CLASS_VIDEO, SUBCLASS_STREAMING)) if x.len() >= 3 => {
                let Some(n) = of else { continue };
                match x[2] {
                    VS_FORMAT_UNCOMPRESSED if x.len() >= 21 => format = guid_format(&x[5..21]).map(|f| (x[3], f)),
                    VS_FORMAT_MJPEG if x.len() >= 4 => format = Some((x[3], MJPG)),
                    // (H.264 and other formats here: their sizes are not
                    // taken for the last one's.)
                    4 | 6 | 0x0a | 0x0c | 0x10 | 0x12..=0x15 => format = None,
                    VS_FRAME_UNCOMPRESSED | VS_FRAME_MJPEG if x.len() >= 26 => {
                        let Some((index, fourcc)) = format else { continue };
                        let mode = Mode { format: fourcc, width: le16(x, 5) as u32, height: le16(x, 7) as u32, intervals: intervals(x) };
                        let fits = mode.width != 0 && mode.height != 0 && crate::picture_size(fourcc, mode.width, mode.height) <= PICTURE_MAX;
                        if fits && !mode.intervals.is_empty() && out[n].frames.len() < MODES_MAX {
                            out[n].frames.push(Frame { format_index: index, frame_index: x[3], mode });
                        }
                    }
                    _ => {}
                }
            }
            (DESC_ENDPOINT, (CLASS_VIDEO, SUBCLASS_STREAMING)) if x.len() >= 7 => {
                let Some(n) = of else { continue };
                if x[2] & 0x80 != 0 && matches!(x[3] & 3, 1 | 2) {
                    let s = Setting { alternate: cur.2, endpoint: x[2], attributes: x[3], max_packet: le16(x, 4), interval: x[6], ..Default::default() };
                    out[n].settings.push(s);
                }
            }
            (DESC_SS_COMPANION, (CLASS_VIDEO, SUBCLASS_STREAMING)) if x.len() >= 6 => {
                let Some(s) = of.and_then(|n| out[n].settings.last_mut()).filter(|s| s.alternate == cur.2) else { continue };
                s.burst = x[2].min(15);
                s.companion = x[3];
                s.bytes_per_interval = le16(x, 4);
            }
            _ => {}
        }
    }
    out.retain(|c| !c.frames.is_empty() && !c.settings.is_empty());
    out
}

/// A control of a camera in the class's terms: unit, selector, bytes,
/// whether it has a sign.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Selector {
    pub unit: u8,
    pub selector: u8,
    pub len: usize,
    pub signed: bool,
}

impl Selector {
    pub fn value(&self, b: &[u8]) -> i32 {
        match (self.len, self.signed) {
            (1, _) => b.first().map_or(0, |&v| v as i32),
            (2, true) => le16(b, 0) as i16 as i32,
            (2, false) => le16(b, 0) as i32,
            _ => le32(b, 0) as i32,
        }
    }
}

impl Camera {
    /// The mode asked for, its interval the nearest there is (0: the
    /// camera's own).
    pub fn find(&self, format: u32, width: u32, height: u32, interval: u32) -> Option<(&Frame, u32)> {
        let f = self.frames.iter().find(|f| (f.mode.format, f.mode.width, f.mode.height) == (format, width, height))?;
        let i = match interval {
            0 => f.mode.intervals[0],
            want => *f.mode.intervals.iter().min_by_key(|i| i.abs_diff(want))?,
        };
        Some((f, i))
    }

    /// The setting for payloads of `payload` bytes: of isochronous ones the
    /// one that takes the least bandwidth (the largest, when none has
    /// enough).
    pub fn setting(&self, payload: u32) -> Option<&Setting> {
        if let Some(bulk) = self.settings.iter().find(|s| !s.isochronous()) {
            return Some(bulk);
        }
        let usable = || self.settings.iter().filter(|s| s.bytes() > 0);
        usable().filter(|s| s.bytes() >= payload).min_by_key(|s| s.bytes()).or_else(|| usable().max_by_key(|s| s.bytes()))
    }

    /// Control `c` ([`device`]`::CONTROL_*`), if the camera has it.
    pub fn control(&self, c: u32) -> Option<Selector> {
        // (processing unit?, bit of bmControls, selector, bytes, signed)
        let (pu, bit, selector, len, signed) = match c {
            device::CONTROL_BRIGHTNESS => (true, 0, 0x02, 2, true),
            device::CONTROL_CONTRAST => (true, 1, 0x03, 2, false),
            device::CONTROL_HUE => (true, 2, 0x06, 2, true),
            device::CONTROL_SATURATION => (true, 3, 0x07, 2, false),
            device::CONTROL_SHARPNESS => (true, 4, 0x08, 2, false),
            device::CONTROL_GAMMA => (true, 5, 0x09, 2, false),
            device::CONTROL_WHITE_BALANCE => (true, 6, 0x0a, 2, false),
            device::CONTROL_BACKLIGHT => (true, 8, 0x01, 2, false),
            device::CONTROL_GAIN => (true, 9, 0x04, 2, false),
            device::CONTROL_POWER_LINE => (true, 10, 0x05, 1, false),
            device::CONTROL_AUTO_WHITE_BALANCE => (true, 12, 0x0b, 1, false),
            device::CONTROL_EXPOSURE_MODE => (false, 1, 0x02, 1, false),
            device::CONTROL_EXPOSURE => (false, 3, 0x04, 4, false),
            device::CONTROL_FOCUS => (false, 5, 0x06, 2, false),
            device::CONTROL_AUTO_FOCUS => (false, 17, 0x08, 1, false),
            device::CONTROL_ZOOM => (false, 9, 0x0b, 2, false),
            _ => return None,
        };
        let (unit, has) = if pu { (self.processing, self.processing_controls) } else { (self.terminal, self.terminal_controls) };
        (unit != 0 && has >> bit & 1 != 0).then_some(Selector { unit, selector, len, signed })
    }
}

/// The parameters of a stream, as the host proposes them and the camera
/// answers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Probe(pub Vec<u8>);

impl Probe {
    /// For a camera of class version `version`.
    pub fn new(version: u16, f: &Frame, interval: u32) -> Probe {
        let len = match version {
            0x0150.. => 48,
            0x0110.. => 34,
            _ => 26,
        };
        let mut b = alloc::vec![0u8; len];
        // The interval is to be kept.
        b[0] = 1;
        b[2] = f.format_index;
        b[3] = f.frame_index;
        b[4..8].copy_from_slice(&interval.to_le_bytes());
        Probe(b)
    }

    pub fn same_mode(&self, f: &Frame) -> bool {
        (self.0[2], self.0[3]) == (f.format_index, f.frame_index)
    }

    pub fn interval(&self) -> u32 {
        le32(&self.0, 4)
    }

    /// Bytes of the largest picture.
    pub fn picture(&self) -> u32 {
        le32(&self.0, 18)
    }

    /// Bytes of a payload.
    pub fn payload(&self) -> u32 {
        le32(&self.0, 22)
    }
}

// Payload header bits.
const FID: u8 = 1 << 0;
const EOF: u8 = 1 << 1;
const ERR: u8 = 1 << 6;

/// Puts pictures together from what the endpoint delivers.
pub struct Assembler {
    /// Exact size of an uncompressed picture (0: compressed).
    exact: usize,
    max: usize,
    /// Bulk: bytes of a payload and of a transfer, and how many of the
    /// current payload have come.
    payload: usize,
    transfer: usize,
    have: usize,
    /// Its flags; it has no header that makes sense.
    flags: u8,
    skip: bool,
    buf: Vec<u8>,
    bad: bool,
    /// The frame ID of the picture being put together.
    fid: Option<u8>,
    /// The one that ended (by its end bit): more of it is not wanted.
    ended: Option<u8>,
    pub damaged: u32,
}

impl Assembler {
    /// For pictures of `mode`, negotiated as `p`; `transfer`: bytes of a
    /// bulk transfer.
    pub fn new(mode: &Mode, p: &Probe, transfer: usize) -> Assembler {
        let exact = crate::picture_size(mode.format, mode.width, mode.height);
        // (Cameras are known to give too small a size for Motion JPEG.)
        let max = if exact != 0 { exact } else { (p.picture() as usize).max(mode.width as usize * mode.height as usize * 2).min(PICTURE_MAX) };
        Assembler {
            exact,
            max,
            payload: p.payload() as usize,
            transfer,
            have: 0,
            flags: 0,
            skip: false,
            buf: Vec::new(),
            bad: false,
            fid: None,
            ended: None,
            damaged: 0,
        }
    }

    /// An isochronous packet: a payload, or nothing. `lost`: it did not
    /// arrive whole. Returns the picture it completes.
    pub fn packet(&mut self, p: &[u8], lost: bool) -> Option<Vec<u8>> {
        if lost {
            // (Before the first payload there is nothing to lose.)
            self.bad |= self.fid.is_some();
            return None;
        }
        let Some((flags, data)) = Self::header(p) else {
            self.bad |= !p.is_empty();
            return None;
        };
        let whole = self.begin(flags);
        self.add(data);
        // (A picture cannot both have been completed by this payload's
        // new ID and end with it, unless it is one payload long: then the
        // one before it is given up for it.)
        self.end(flags).or(whole)
    }

    /// A bulk transfer: a payload takes one or more, the last one short
    /// unless the payload is as long as agreed.
    pub fn bulk(&mut self, t: &[u8], lost: bool) -> Option<Vec<u8>> {
        if lost {
            self.bad |= self.fid.is_some();
            self.have = 0;
            self.skip = false;
            return None;
        }
        let first = self.have == 0 && !self.skip;
        self.have += t.len();
        let last = t.len() < self.transfer || (self.payload != 0 && self.have >= self.payload);
        let mut out = None;
        if first {
            match Self::header(t) {
                Some((flags, data)) => {
                    out = self.begin(flags);
                    self.add(data);
                    self.flags = flags;
                }
                None => {
                    self.bad |= !t.is_empty();
                    self.skip = true;
                }
            }
        } else if !self.skip {
            self.add(t);
        }
        if last {
            if !self.skip {
                out = self.end(self.flags).or(out);
            }
            self.have = 0;
            self.skip = false;
        }
        out
    }

    /// A payload's flags and what follows its header.
    fn header(p: &[u8]) -> Option<(u8, &[u8])> {
        let len = *p.first()? as usize;
        if len < 2 || len > p.len() { None } else { Some((p[1], &p[len..])) }
    }

    /// A payload begins: if it is of another picture, the one so far is
    /// complete.
    fn begin(&mut self, flags: u8) -> Option<Vec<u8>> {
        let id = flags & FID;
        let mut whole = None;
        if self.fid.is_some_and(|f| f != id) {
            whole = self.finish();
        }
        if self.ended.is_some_and(|e| e != id) {
            self.ended = None;
        }
        self.fid = Some(id);
        self.bad |= flags & ERR != 0;
        whole
    }

    fn add(&mut self, data: &[u8]) {
        if self.ended.is_some() || self.bad {
            return;
        }
        if self.buf.len() + data.len() > self.max {
            self.bad = true;
            return;
        }
        if self.buf.capacity() == 0 {
            self.buf.reserve(if self.exact != 0 { self.exact } else { self.max / 8 });
        }
        self.buf.extend_from_slice(data);
    }

    fn end(&mut self, flags: u8) -> Option<Vec<u8>> {
        if flags & EOF == 0 || self.ended.is_some() {
            return None;
        }
        let r = self.finish();
        self.ended = Some(flags & FID);
        r
    }

    /// The picture so far, if it is whole.
    fn finish(&mut self) -> Option<Vec<u8>> {
        let was_ended = self.ended.is_some();
        let b = core::mem::take(&mut self.buf);
        let bad = core::mem::take(&mut self.bad);
        if b.is_empty() && !bad || was_ended {
            return None;
        }
        let whole = if self.exact != 0 { b.len() == self.exact } else { b.starts_with(&[0xff, 0xd8]) };
        if bad || !whole {
            self.damaged = self.damaged.wrapping_add(1);
            return None;
        }
        Some(b)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn iface(n: u8, alt: u8, eps: u8, sub: u8, name: u8) -> Vec<u8> {
        vec![9, 4, n, alt, eps, CLASS_VIDEO, sub, 0, name]
    }

    fn frame(kind: u8, index: u8, w: u16, h: u16, def: u32, list: &[u32]) -> Vec<u8> {
        let mut v = vec![(26 + 4 * list.len()) as u8, 0x24, kind, index, 0];
        v.extend(w.to_le_bytes());
        v.extend(h.to_le_bytes());
        v.extend([0; 12]);
        v.extend(def.to_le_bytes());
        v.push(list.len() as u8);
        v.extend(list.iter().flat_map(|i| i.to_le_bytes()));
        v
    }

    fn yuy2(index: u8) -> Vec<u8> {
        let mut v = vec![27, 0x24, 4, index, 1];
        v.extend(b"YUY2\0\0\x10\0\x80\0\0\xaa\0\x38\x9b\x71");
        v.extend([16, 1, 0, 0, 0, 0]);
        v
    }

    /// A laptop's: a colour camera with MJPEG, YUY2 and H.264, an infrared
    /// one, an audio interface between.
    fn laptop() -> Vec<u8> {
        let mut d = vec![9, 2, 0, 0, 5, 1, 0, 0x80, 250];
        d.extend([8, 0x0b, 0, 2, 14, 3, 0, 5]);
        d.extend(iface(0, 0, 1, 1, 4));
        d.extend([13, 0x24, 1, 0x10, 0x01, 0, 0, 0, 0, 0, 0, 1, 1]);
        d.extend([18, 0x24, 2, 1, 1, 2, 0, 0, 0, 0, 0, 0, 0, 0, 3, 0x0a, 0, 2]);
        d.extend([11, 0x24, 5, 2, 1, 0, 0, 2, 0x3f, 0x14, 0]);
        d.extend([7, 5, 0x87, 3, 16, 0, 6]);
        d.extend(iface(1, 0, 0, 2, 0));
        d.extend([14, 0x24, 1, 2, 0, 0, 0x81, 0, 3, 0, 0, 0, 1, 0]);
        d.extend([11, 0x24, 6, 1, 2, 1, 1, 0, 0, 0, 0]);
        d.extend(frame(7, 1, 1280, 720, 333333, &[333333, 666666]));
        d.extend(frame(7, 2, 640, 480, 333333, &[333333]));
        d.extend(yuy2(2));
        d.extend(frame(5, 1, 640, 480, 333333, &[333333, 2000000]));
        let mut h264 = yuy2(3);
        h264[2] = 0x10;
        d.extend(h264);
        d.extend(frame(5, 9, 1920, 1080, 333333, &[333333]));
        for (alt, mps) in [(1u8, 0x0080u16), (2, 0x0400), (3, 0x0c00), (4, 0x1400)] {
            d.extend(iface(1, alt, 1, 2, 0));
            d.extend([7, 5, 0x81, 5]);
            d.extend(mps.to_le_bytes());
            d.push(1);
        }
        d.extend([9, 4, 2, 0, 0, 1, 1, 0, 0]);
        d.extend([9, 0x24, 1, 0, 1, 9, 0, 1, 3]);
        d.extend(iface(3, 0, 0, 1, 6));
        d.extend([13, 0x24, 1, 0x10, 0x01, 0, 0, 0, 0, 0, 0, 1, 4]);
        d.extend(iface(4, 0, 0, 2, 0));
        let mut l8 = yuy2(1);
        l8[5..9].copy_from_slice(&[50, 0, 0, 0]);
        d.extend(l8);
        d.extend(frame(5, 1, 640, 360, 666666, &[]).into_iter().chain([0; 12]).enumerate().map(|(i, b)| match i {
            0 => 38,
            // From 30 to 10 a second.
            26..30 => 333333u32.to_le_bytes()[i - 26],
            30..34 => 1000000u32.to_le_bytes()[i - 30],
            _ => b,
        }));
        d.extend(iface(4, 1, 1, 2, 0));
        d.extend([7, 5, 0x82, 5, 0, 4, 1, 6, 0x30, 2, 0, 0, 12]);
        d
    }

    #[test]
    fn a_laptop_has_two() {
        let c = cameras(&laptop());
        assert_eq!(c.len(), 2);
        let a = &c[0];
        assert_eq!((a.version, a.control, a.streaming, a.name), (0x110, 0, 1, 5));
        assert_eq!((a.terminal, a.terminal_controls, a.processing, a.processing_controls), (1, 0x2000a, 2, 0x143f));
        let modes: Vec<_> = a.frames.iter().map(|f| (f.format_index, f.frame_index, f.mode.format, f.mode.width)).collect();
        assert_eq!(modes, [(1, 1, MJPG, 1280), (1, 2, MJPG, 640), (2, 1, YUY2, 640)]);
        assert_eq!(a.settings.iter().map(|s| s.bytes()).collect::<Vec<_>>(), [128, 1024, 2048, 3072]);
        assert_eq!(a.setting(1000).unwrap().alternate, 2);
        assert_eq!(a.setting(3072).unwrap().alternate, 4);
        assert_eq!(a.setting(9000).unwrap().alternate, 4);
        assert_eq!(a.find(YUY2, 640, 480, 1_800_000).unwrap().1, 2_000_000);
        assert_eq!(a.find(YUY2, 640, 480, 0).unwrap().1, 333333);
        assert!(a.find(YUY2, 1280, 720, 0).is_none());
        let b = &c[1];
        assert_eq!((b.control, b.streaming, b.name), (3, 4, 6));
        assert_eq!(b.frames[0].mode.format, GREY);
        assert_eq!(b.frames[0].mode.intervals, [666666, 333333, 400000, 416666, 500000, 1000000]);
        assert_eq!((b.settings[0].burst, b.settings[0].bytes()), (2, 3072));
        assert!(b.control(device::CONTROL_BRIGHTNESS).is_none());
    }

    #[test]
    fn controls_of_the_units() {
        let c = &cameras(&laptop())[0];
        let b = c.control(device::CONTROL_BRIGHTNESS).unwrap();
        assert_eq!((b.unit, b.selector, b.len), (2, 2, 2));
        assert_eq!(b.value(&(-5i16).to_le_bytes()), -5);
        assert_eq!(c.control(device::CONTROL_AUTO_FOCUS).unwrap().unit, 1);
        assert!(c.control(device::CONTROL_GAIN).is_none());
        assert!(c.control(0).is_none());
    }

    #[test]
    fn cut_and_damaged_descriptors() {
        let whole = laptop();
        for n in 0..whole.len() {
            let _ = cameras(&whole[..n]);
        }
        // Any byte wrong: no panic.
        for n in 0..whole.len() {
            for v in [0, 1, 0xff] {
                let mut d = whole.clone();
                d[n] = v;
                for c in cameras(&d) {
                    let _ = (c.setting(1), c.control(1), c.find(YUY2, 640, 480, 5));
                }
            }
        }
    }

    fn mode(format: u32, width: u32, height: u32) -> (Mode, Probe) {
        let m = Mode { format, width, height, intervals: vec![333333] };
        let mut p = Probe::new(0x100, &Frame { format_index: 1, frame_index: 1, mode: m.clone() }, 333333);
        p.0[22..26].copy_from_slice(&40u32.to_le_bytes());
        (m, p)
    }

    fn payload(flags: u8, data: &[u8]) -> Vec<u8> {
        let mut v = vec![12, 0x80 | flags];
        v.resize(12, 0);
        v.extend(data);
        v
    }

    #[test]
    fn pictures_from_packets() {
        let (m, p) = mode(GREY, 8, 2);
        let mut a = Assembler::new(&m, &p, 0);
        // The middle of a picture first: dropped.
        assert_eq!(a.packet(&payload(0, &[9; 8]), false), None);
        assert_eq!(a.packet(&payload(FID, &[1; 8]), false), None);
        assert_eq!(a.damaged, 1);
        assert_eq!(a.packet(&[], false), None);
        assert_eq!(a.packet(&payload(FID | EOF, &[2; 8]), false).unwrap()[8], 2);
        // Left-overs of a picture that ended.
        assert_eq!(a.packet(&payload(FID, &[]), false), None);
        assert_eq!(a.packet(&payload(FID | EOF, &[5]), false), None);
        // Without an end bit: the next picture's ID ends it.
        assert_eq!(a.packet(&payload(0, &[3; 16]), false), None);
        assert_eq!(a.packet(&payload(FID, &[4; 8]), false), Some(vec![3; 16]));
        // A lost packet, then a good picture.
        assert_eq!(a.packet(&[], true), None);
        assert_eq!(a.packet(&payload(FID | EOF, &[4; 8]), false), None);
        assert_eq!(a.damaged, 2);
        assert_eq!(a.packet(&payload(EOF, &[6; 16]), false), Some(vec![6; 16]));
        // One the camera says is wrong, one too long.
        assert_eq!(a.packet(&payload(FID | EOF | ERR, &[6; 16]), false), None);
        assert_eq!(a.packet(&payload(EOF, &[6; 17]), false), None);
        assert_eq!(a.damaged, 4);
    }

    #[test]
    fn pictures_from_bulk_transfers() {
        let (m, p) = mode(MJPG, 8, 8);
        // Payloads of 40 bytes at most, transfers of 16.
        let mut a = Assembler::new(&m, &p, 16);
        let mut picture = vec![0xff, 0xd8];
        picture.extend(0..50u8);
        let mut out = Vec::new();
        for round in 0..3u8 {
            let id = round & 1;
            for (k, part) in picture.chunks(28).enumerate() {
                let last = (k + 1) * 28 >= picture.len();
                for t in payload(id | if last { EOF } else { 0 }, part).chunks(16) {
                    out.extend(a.bulk(t, false));
                }
            }
        }
        assert_eq!(out.len(), 3);
        assert!(out.iter().all(|o| *o == picture));
        assert_eq!(a.damaged, 0);
    }
}
