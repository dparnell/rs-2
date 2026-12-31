//! The display engine through GSP-RM, release 570.144: which outputs a
//! card has, what is attached to them.

use alloc::vec::Vec;

use crate::{rd32, Error, Result};

/// GSP-RM's object for outputs, under a device.
pub const COMMON: u32 = 0x73;

/// Requests to GSP-RM's own subdevice.
pub const INSTANCE_MEMORY: u32 = 0x2080_0a49;
pub const STATIC_INFO: u32 = 0x2080_0a01;
pub const BRIGHTNESS: u32 = 0x2080_0ac6;
/// Requests to a [`COMMON`] object.
pub const HEADS: u32 = 0x73_0102;
pub const SUPPORTED: u32 = 0x73_0107;
pub const CONNECTED: u32 = 0x73_0108;
pub const ACTIVE: u32 = 0x73_010c;
pub const EDID: u32 = 0x73_0245;
pub const CONNECTOR: u32 = 0x73_0250;
pub const HEAD_MASK: u32 = 0x73_0287;
pub const OUTPUT: u32 = 0x73_028b;
pub const ASSIGN: u32 = 0x73_1152;
pub const HDMI: u32 = 0x73_0273;
pub const HDMI_ABILITIES: u32 = 0x73_0293;
pub const TRAIN: u32 = 0x73_1343;
pub const STREAM: u32 = 0x73_1362;
pub const AUX: u32 = 0x73_1341;
pub const MANUAL_DISPLAYPORT: u32 = 0x73_1365;

/// The display engine's own memory: this much, at a multiple of it.
pub const INSTANCE_SIZE: u64 = 0x1_0000;

pub fn dwords(d: &[u32]) -> Vec<u8> {
    d.iter().flat_map(|v| v.to_le_bytes()).collect()
}

fn padded(d: &[u32], len: usize) -> Vec<u8> {
    let mut m = dwords(d);
    m.resize(len, 0);
    m
}

/// [`INSTANCE_MEMORY`]: video memory at `at`.
pub fn instance_params(at: u64) -> Vec<u8> {
    const VIDEO: u32 = 2;
    const WRITE_COMBINED: u32 = 2;
    dwords(&[at as u32, (at >> 32) as u32, INSTANCE_SIZE as u32, 0, VIDEO, WRITE_COMBINED])
}

pub const STATIC_INFO_SIZE: usize = 36;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Static {
    pub windows: u32,
    pub heads: u32,
    /// Outputs of a built-in panel.
    pub internal: u32,
}

pub fn static_info(b: &[u8]) -> Result<Static> {
    Ok(Static { windows: rd32(b, 4)?, heads: rd32(b, 12)?, internal: rd32(b, 20)? })
}

/// [`BRIGHTNESS`]: the computer's firmware says nothing about it.
pub fn brightness_params() -> Vec<u8> {
    const NOT_SUPPORTED: u32 = 0x56;
    padded(&[NOT_SUPPORTED], 4 + 2 + 4096 + 2)
}

/// The parameters of a request about one output or a set of them.
pub fn about(display: u32, len: usize) -> Vec<u8> {
    padded(&[0, display], len)
}

pub const CONNECTED_SIZE: usize = 16;
/// [`CONNECTED`]: which of `mask` have something attached.
pub fn connected_params(mask: u32) -> Vec<u8> {
    padded(&[0, 0, mask], CONNECTED_SIZE)
}

pub const CONNECTOR_SIZE: usize = 20 + 4 * 12 + 4;
/// The connector's kind (`NV0073_CTRL_SPECIFIC_CONNECTOR_DATA_TYPE_*`).
pub fn connector(b: &[u8]) -> Result<Option<u32>> {
    Ok(if rd32(b, 16)? == 0 { None } else { Some(rd32(b, 24)?) })
}

pub fn connector_name(kind: u32) -> &'static str {
    match kind {
        0x00..=0x03 => "VGA",
        0x30..=0x38 => "DVI",
        0x46 | 0x48 => "DisplayPort",
        0x47 => "built-in panel (DisplayPort)",
        0x61 | 0x63 => "HDMI",
        0x71 => "USB-C",
        _ => "connector",
    }
}

pub const OUTPUT_SIZE: usize = 56;
/// What drives an output.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Output {
    /// The serial output resource's number.
    pub sor: u32,
    pub kind: u32,
    /// `NV0073_CTRL_SPECIFIC_OR_PROTOCOL_*`.
    pub protocol: u32,
}

pub const SINGLE_TMDS_A: u32 = 1;
pub const SINGLE_TMDS_B: u32 = 2;
pub const DISPLAYPORT_A: u32 = 8;
pub const DISPLAYPORT_B: u32 = 9;

impl Output {
    pub fn displayport(&self) -> bool {
        matches!(self.protocol, DISPLAYPORT_A | DISPLAYPORT_B)
    }
}

pub fn output(b: &[u8]) -> Result<Output> {
    Ok(Output { sor: rd32(b, 8)?, kind: rd32(b, 12)?, protocol: rd32(b, 16)? })
}

pub const ASSIGN_SIZE: usize = 80;
/// The answer to [`ASSIGN`] (its question is [`about`]): the output
/// resource `display` has now.
pub fn assigned(b: &[u8], display: u32) -> Result<u32> {
    for sor in 0..4 {
        if rd32(b, 40 + sor * 8)? & display != 0 {
            return Ok(sor as u32);
        }
    }
    Err(Error::NotFound)
}

/// [`HDMI`]: speak it, not only DVI's part of it.
pub fn hdmi_params(display: u32) -> Vec<u8> {
    dwords(&[0, display, 1])
}

/// [`TRAIN`]: a DisplayPort link of this kind, as far as `target`: the
/// signal repeaters on the way are 1 and up, the monitor is 0. `adjust`:
/// the monitor may ask for changes afterwards ([`adjusts`]).
pub fn train_params(display: u32, l: &crate::evo::Link, target: u32, adjust: bool) -> Vec<u8> {
    const LANES: u32 = 1;
    const RATE: u32 = 1 << 1;
    const ENHANCED: u32 = 1 << 7;
    const ADJUST: u32 = 1 << 10;
    const REPEATERS: u32 = 1 << 13;
    let cmd = LANES | RATE | REPEATERS | if l.enhanced { ENHANCED } else { 0 } | if adjust { ADJUST } else { 0 };
    dwords(&[0, display, cmd, l.lanes | l.rate << 8 | target << 19, 0, 0, 0])
}

/// Whether a monitor's first registers ask for that.
pub fn adjusts(r: &[u8]) -> bool {
    r.len() > 3 && r[2] & 0x20 != 0 && r[3] & 0x80 == 0
}

/// Where the registers of the repeaters are, and that for their mode: they
/// pass on what they get, or are trained one after the other.
pub const REPEATERS_AT: u32 = 0xf_0000;
pub const REPEATERS_MODE: u32 = 0xf_0003;
pub const REPEATERS_PASS: u8 = 0x55;
pub const REPEATERS_TRAINED: u8 = 0xaa;

/// From the first eight of those: how many there are, and the most they
/// take: rate and lanes.
pub fn repeaters(r: &[u8]) -> (u32, u32, u32) {
    if r.len() < 5 || r[0] < 0x14 || !r[2].is_power_of_two() {
        return (0, 0, 0);
    }
    (r[2].leading_zeros() + 1, r[1].into(), (r[4] & 0x1f).into())
}

/// The answer to [`TRAIN`], also to one refused: the errors (0: the link
/// works), and after how many milliseconds to ask again.
pub fn trained(b: &[u8]) -> Result<(u32, u32)> {
    Ok((rd32(b, 16)?, rd32(b, 20)?))
}

/// [`STREAM`]: how `head`'s picture is packed for `sor`
/// ([`crate::evo::Link::stream`]).
pub fn stream_params(head: u32, sor: u32, second: bool, enhanced: bool, how: (u32, u32, u32)) -> Vec<u8> {
    let mut d = [0; 21];
    d[1..5].copy_from_slice(&[head, sor, second.into(), 1]);
    d[6..8].copy_from_slice(&[how.1, how.2]);
    d[17..20].copy_from_slice(&[enhanced.into(), 64, how.0]);
    dwords(&d)
}

pub const EDID_SIZE: usize = 16 + 2048;
/// The answer to [`EDID`].
pub fn edid(b: &[u8]) -> Result<&[u8]> {
    let n = rd32(b, 8)? as usize;
    b.get(16..).and_then(|d| d.get(..n)).filter(|d| d.len() >= 128).ok_or(Error::Truncated)
}

pub const AUX_SIZE: usize = 48;
/// Most bytes at once on DisplayPort's side channel.
pub const AUX_DATA: usize = 16;
const NATIVE: u32 = 1 << 3;
const READ: u32 = 1;
const I2C_MORE: u32 = 1 << 2;

fn aux(display: u32, cmd: u32, at: u32, data: &[u8], len: usize) -> Vec<u8> {
    let mut m = padded(&[0, display, 0, cmd, at], AUX_SIZE);
    m[20..20 + data.len()].copy_from_slice(data);
    // The size is one less.
    m[36..40].copy_from_slice(&(len as u32 - 1).to_le_bytes());
    m
}

/// [`AUX`]: `len` bytes of the monitor's registers.
pub fn aux_read(display: u32, at: u32, len: usize) -> Vec<u8> {
    aux(display, NATIVE | READ, at, &[], len.min(AUX_DATA))
}

pub fn aux_write(display: u32, at: u32, data: &[u8]) -> Vec<u8> {
    let data = &data[..data.len().min(AUX_DATA)];
    aux(display, NATIVE, at, data, data.len())
}

/// The I2C bus behind it, where the EDID is.
pub fn i2c_read(display: u32, device: u32, len: usize, more: bool) -> Vec<u8> {
    aux(display, READ | if more { I2C_MORE } else { 0 }, device, &[], len.min(AUX_DATA))
}

pub fn i2c_write(display: u32, device: u32, data: &[u8], more: bool) -> Vec<u8> {
    let data = &data[..data.len().min(AUX_DATA)];
    aux(display, if more { I2C_MORE } else { 0 }, device, data, data.len())
}

/// The answer to [`AUX`]: the bytes, unless the monitor refused.
pub fn aux_answer(b: &[u8]) -> Result<&[u8]> {
    let n = rd32(b, 36)? as usize;
    if rd32(b, 40)? != 0 || n > AUX_DATA {
        return Err(Error::NotFound);
    }
    b.get(20..20 + n).ok_or(Error::Truncated)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages() {
        assert_eq!(rd32(&instance_params(0x1_2345_0000), 4), Ok(1));
        assert_eq!(brightness_params().len(), 4104);
        assert_eq!(connected_params(0xf00), dwords(&[0, 0, 0xf00, 0]));
        let mut m = aux_read(0x100, 0x202, 6);
        assert_eq!((m.len(), rd32(&m, 12), rd32(&m, 16), rd32(&m, 36)), (AUX_SIZE, Ok(9), Ok(0x202), Ok(5)));
        m[20..22].copy_from_slice(&[7, 8]);
        m[36] = 2;
        assert_eq!(aux_answer(&m), Ok(&[7u8, 8][..]));
        m[40] = 1;
        assert!(aux_answer(&m).is_err());
        let m = aux_write(1, 0x100, &[1, 2, 3]);
        assert_eq!((m[20..24].to_vec(), m[12], m[36]), ([1, 2, 3, 0].to_vec(), 8, 2));
    }

    #[test]
    fn answers() {
        let mut b = about(0x100, EDID_SIZE);
        assert!(edid(&b).is_err());
        b[8..12].copy_from_slice(&256u32.to_le_bytes());
        assert_eq!(edid(&b).unwrap().len(), 256);
        b[8..12].copy_from_slice(&4096u32.to_le_bytes());
        assert!(edid(&b).is_err());
        assert_eq!(connector(&dwords(&[0, 1, 0, 0, 1, 0, 0x71, 0])), Ok(Some(0x71)));
        assert_eq!(connector(&dwords(&[0; 8])), Ok(None));
        let mut a = about(0x400, ASSIGN_SIZE);
        assert!(assigned(&a, 0x400).is_err());
        a[57] = 4;
        assert_eq!(assigned(&a, 0x400), Ok(2));
        let l = crate::evo::Link { lanes: 4, rate: 0x14, enhanced: true };
        assert_eq!(rd32(&train_params(1, &l, 2, true), 12), Ok(2 << 19 | 0x1404));
        assert_eq!(repeaters(&[0x14, 0x1e, 0x80, 0x55, 4, 0, 0, 0]), (1, 0x1e, 4));
        assert_eq!(repeaters(&[0x14, 0x1e, 0x10, 0x55, 4, 0, 0, 0]).0, 4);
        assert_eq!((repeaters(&[0; 8]), repeaters(&[])), ((0, 0, 0), (0, 0, 0)));
        let s = stream_params(1, 2, false, true, (20, 30, 40));
        assert_eq!((s.len(), s[16], s[24], s[28], s[68], s[72], s[76]), (84, 1, 30, 40, 1, 64, 20));
        let o = output(&dwords(&[0, 1, 2, 2, 8, 0, 0, 0])).unwrap();
        assert!(o.displayport() && o.sor == 2);
    }
}
