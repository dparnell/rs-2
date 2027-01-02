//! `\DEV\CAMERA$`: DosDevIOCtl category [`CATEGORY`]. Parameters and data
//! are little-endian 32-bit words; the functions' comments say which.
//!
//! Several programs can watch one camera. Each is a viewer ([`START`]); the
//! camera runs while it has one, in the format of the first. A viewer that
//! has not asked for a picture for [`LEASE_MS`] is forgotten, so a program
//! that ended without [`STOP`] does not leave the camera on.

use alloc::string::String;
use alloc::vec::Vec;

pub const NAME: &str = "CAMERA$";
pub const CATEGORY: u32 = 0x91;

/// Data out: how many cameras there are, and a number that changes when
/// one comes or goes.
pub const COUNT: u32 = 0x60;
/// Parameters: index from 0. Data out: [`Info`].
pub const INFO: u32 = 0x61;
/// Parameters: camera, index from 0. Data out: [`Mode`]. Error
/// [`ERROR_NO_MORE`] past the last.
pub const MODE: u32 = 0x62;
/// Parameters: camera, format, width, height, interval (0: the mode's
/// own). Data out: the viewer, then the [`Mode`] the camera runs in, with
/// the one interval. Not the one asked for if somebody watches it already.
pub const START: u32 = 0x63;
/// Parameters: viewer.
pub const STOP: u32 = 0x64;
/// Parameters: viewer, the number of the last picture seen (0: none),
/// milliseconds to wait. Data out: [`Picture`], the newest one.
pub const WAIT: u32 = 0x65;
/// Parameters: viewer, picture number, offset. Data out: its bytes from
/// there, as many as the buffer takes. Error [`ERROR_TOO_LATE`]: that
/// picture is gone, newer ones have come.
pub const READ: u32 = 0x66;
/// Parameters: camera, control (`CONTROL_*`). Data out: [`Control`].
pub const GET_CONTROL: u32 = 0x67;
/// Parameters: camera, control, value.
pub const SET_CONTROL: u32 = 0x68;

pub const LEASE_MS: u64 = 3000;
/// The longest [`WAIT`].
pub const WAIT_MAX_MS: u32 = 2000;

/// The camera (or the viewer) is not there, or not any more.
pub const ERROR_GONE: u32 = 20;
/// The camera did not answer as it should.
pub const ERROR_FAILED: u32 = 31;
pub const ERROR_TOO_LATE: u32 = 33;
pub const ERROR_PARAMETER: u32 = 87;
pub const ERROR_TIMEOUT: u32 = 121;
pub const ERROR_NO_MORE: u32 = 259;
/// Another camera of the same device is on, or the bus is full.
pub const ERROR_BUSY: u32 = 170;
/// The camera has no such control.
pub const ERROR_NOT_SUPPORTED: u32 = 50;

pub const CONTROL_BRIGHTNESS: u32 = 1;
pub const CONTROL_CONTRAST: u32 = 2;
pub const CONTROL_HUE: u32 = 3;
pub const CONTROL_SATURATION: u32 = 4;
pub const CONTROL_SHARPNESS: u32 = 5;
pub const CONTROL_GAMMA: u32 = 6;
pub const CONTROL_WHITE_BALANCE: u32 = 7;
pub const CONTROL_BACKLIGHT: u32 = 8;
pub const CONTROL_GAIN: u32 = 9;
/// 0 off, 1 50 Hz, 2 60 Hz (, 3 automatic).
pub const CONTROL_POWER_LINE: u32 = 10;
/// 0 or 1.
pub const CONTROL_AUTO_WHITE_BALANCE: u32 = 11;
/// 1 manual, 2 automatic, 4 shutter priority, 8 aperture priority.
pub const CONTROL_EXPOSURE_MODE: u32 = 12;
/// In units of 100 microseconds.
pub const CONTROL_EXPOSURE: u32 = 13;
pub const CONTROL_FOCUS: u32 = 14;
/// 0 or 1.
pub const CONTROL_AUTO_FOCUS: u32 = 15;
pub const CONTROL_ZOOM: u32 = 16;
pub const CONTROLS: u32 = 16;

/// Intervals a [`Mode`] lists at most.
pub const INTERVALS: usize = 16;
pub const NAME_MAX: usize = 64;

/// Words as they are in an IOCtl's buffer.
pub fn words(b: &[u8]) -> Vec<u32> {
    b.as_chunks::<4>().0.iter().map(|w| u32::from_le_bytes(*w)).collect()
}

pub fn bytes(w: &[u32]) -> Vec<u8> {
    w.iter().flat_map(|v| v.to_le_bytes()).collect()
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Info {
    /// What the other functions call it; never given to another one.
    pub camera: u32,
    pub vendor: u16,
    pub product: u16,
    /// Programs watching.
    pub viewers: u32,
    pub modes: u32,
    pub name: String,
}

impl Info {
    pub const SIZE: usize = 5 * 4 + NAME_MAX;

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut v = bytes(&[self.camera, self.vendor as u32 | (self.product as u32) << 16, self.viewers, self.modes, 0]);
        // (The last byte stays 0.)
        v.extend(self.name.bytes().take(NAME_MAX - 1));
        v.resize(Self::SIZE, 0);
        v
    }

    pub fn from_bytes(b: &[u8]) -> Option<Info> {
        let w = words(b.get(..20)?);
        let name = b.get(20..Self::SIZE)?;
        let name = &name[..name.iter().position(|&c| c == 0).unwrap_or(name.len())];
        let name = String::from_utf8_lossy(name).into_owned();
        Some(Info { camera: w[0], vendor: w[1] as u16, product: (w[1] >> 16) as u16, viewers: w[2], modes: w[3], name })
    }
}

/// A format and size with the intervals between pictures it has, in units
/// of 100 ns (333333: 30 a second), the camera's own choice first.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Mode {
    /// As in [`crate::fourcc`].
    pub format: u32,
    pub width: u32,
    pub height: u32,
    pub intervals: Vec<u32>,
}

impl Mode {
    pub const SIZE: usize = (4 + INTERVALS) * 4;

    pub fn to_bytes(&self) -> Vec<u8> {
        let n = self.intervals.len().min(INTERVALS);
        let mut w = alloc::vec![self.format, self.width, self.height, n as u32];
        w.extend(&self.intervals[..n]);
        w.resize(4 + INTERVALS, 0);
        bytes(&w)
    }

    pub fn from_bytes(b: &[u8]) -> Option<Mode> {
        let w = words(b.get(..Self::SIZE)?);
        let n = (w[3] as usize).min(INTERVALS);
        Some(Mode { format: w[0], width: w[1], height: w[2], intervals: w[4..4 + n].to_vec() })
    }

    /// The most pictures a second, times 10.
    pub fn rate10(&self) -> u32 {
        self.intervals.iter().filter(|&&i| i > 0).min().map_or(0, |&i| (100_000_000 + i / 2) / i)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Picture {
    /// From 1.
    pub number: u32,
    pub size: u32,
    /// When it was complete: milliseconds since the computer started.
    pub time: u32,
    /// Pictures so far that came damaged and were dropped.
    pub damaged: u32,
}

impl Picture {
    pub const SIZE: usize = 16;

    pub fn to_bytes(&self) -> Vec<u8> {
        bytes(&[self.number, self.size, self.time, self.damaged])
    }

    pub fn from_bytes(b: &[u8]) -> Option<Picture> {
        let w = words(b.get(..Self::SIZE)?);
        Some(Picture { number: w[0], size: w[1], time: w[2], damaged: w[3] })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Control {
    pub min: i32,
    pub max: i32,
    pub step: i32,
    pub default: i32,
    pub value: i32,
}

impl Control {
    pub const SIZE: usize = 20;

    pub fn to_bytes(&self) -> Vec<u8> {
        bytes(&[self.min, self.max, self.step, self.default, self.value].map(|v| v as u32))
    }

    pub fn from_bytes(b: &[u8]) -> Option<Control> {
        let w = words(b.get(..Self::SIZE)?);
        Some(Control { min: w[0] as i32, max: w[1] as i32, step: w[2] as i32, default: w[3] as i32, value: w[4] as i32 })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips() {
        let i = Info { camera: 3, vendor: 0x46d, product: 0x82d, viewers: 1, modes: 20, name: "HD Pro Webcam".into() };
        assert_eq!(Info::from_bytes(&i.to_bytes()), Some(i.clone()));
        let long = Info { name: "x".repeat(200), ..i };
        assert_eq!(Info::from_bytes(&long.to_bytes()).unwrap().name.len(), NAME_MAX - 1);
        let m = Mode { format: crate::YUY2, width: 640, height: 480, intervals: vec![333333, 666666] };
        assert_eq!(Mode::from_bytes(&m.to_bytes()), Some(m.clone()));
        assert_eq!(m.rate10(), 300);
        let c = Control { min: -64, max: 64, step: 1, default: 0, value: -3 };
        assert_eq!(Control::from_bytes(&c.to_bytes()), Some(c));
        let p = Picture { number: 9, size: 4, time: 5, damaged: 1 };
        assert_eq!(Picture::from_bytes(&p.to_bytes()), Some(p));
        assert_eq!(Picture::from_bytes(&[0; 15]), None);
    }
}
