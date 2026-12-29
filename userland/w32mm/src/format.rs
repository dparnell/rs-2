//! Wave formats: which ones there are, and what the kernel's streams
//! (8- and 16-bit PCM, one or two channels) get instead of the others.

use alloc::borrow::Cow;
use alloc::vec::Vec;

use mmfmt::wav::{self, WaveFormat};

use crate::sys::*;

const PCM: u16 = 1;
const FLOAT: u16 = 3;
const EXTENSIBLE: u16 = 0xfffe;

/// A format as the program gave it, and as the kernel's stream has it.
#[derive(Clone, Copy, Debug)]
pub struct Format {
    pub app: WaveFormat,
    pub dev: WaveFormat,
}

impl Format {
    pub fn of(app: WaveFormat) -> Option<Format> {
        if !(4000..=96000).contains(&app.rate) || !(1..=2).contains(&app.channels) {
            return None;
        }
        if app.is_plain_pcm() {
            return Some(Format { app, dev: app });
        }
        let wide = matches!((app.tag, app.bits), (PCM, 24 | 32) | (FLOAT, 32));
        (wide || app.is_decodable()).then(|| Format { app, dev: app.pcm16() })
    }

    /// WAVEFORMATEX (or the shorter PCMWAVEFORMAT) at `p`.
    pub fn read(p: usize) -> Option<Format> {
        if p == 0 {
            return None;
        }
        let mut f = WaveFormat {
            tag: rd16(p, 0) as u16,
            channels: rd16(p, 2) as u16,
            rate: rd(p, 4),
            avg_bytes: rd(p, 8),
            block_align: rd16(p, 12) as u16,
            bits: rd16(p, 14) as u16,
        };
        if f.tag == EXTENSIBLE {
            // WAVEFORMATEXTENSIBLE's SubFormat starts with the tag.
            f.tag = if rd16(p, 16) >= 22 { rd16(p, 24) as u16 } else { 0 };
        }
        if matches!(f.tag, PCM | FLOAT) {
            f.block_align = f.channels.wrapping_mul(f.bits / 8);
            f.avg_bytes = f.rate.wrapping_mul(f.block_align as u32);
        }
        Format::of(f)
    }

    /// Whether the device plays it as it is.
    pub fn direct(&self) -> bool {
        self.app == self.dev
    }

    /// The device's bytes for a piece of the program's (whole frames).
    pub fn convert<'a>(&self, d: &'a [u8]) -> Cow<'a, [u8]> {
        let block = self.dev.block_align.max(1) as usize;
        if self.direct() {
            return Cow::Borrowed(&d[..d.len() - d.len() % block]);
        }
        let s: Vec<i16> = match (self.app.tag, self.app.bits) {
            (PCM, 24) => d.chunks_exact(3).map(|s| i16::from_le_bytes([s[1], s[2]])).collect(),
            (PCM, 32) => d.chunks_exact(4).map(|s| i16::from_le_bytes([s[2], s[3]])).collect(),
            (FLOAT, _) => d.chunks_exact(4).map(|s| (f32::from_le_bytes([s[0], s[1], s[2], s[3]]) * 32767.0) as i16).collect(),
            _ => wav::decode_pcm16(&self.app, d).unwrap_or_default(),
        };
        let mut v: Vec<u8> = s.iter().flat_map(|x| x.to_le_bytes()).collect();
        v.truncate(v.len() - v.len() % block);
        Cow::Owned(v)
    }

    /// Device bytes as the program's.
    pub fn app_bytes(&self, dev: u64) -> u64 {
        if self.direct() {
            return dev;
        }
        let frames = dev / self.dev.block_align.max(1) as u64;
        match self.app.tag {
            2 | 0x11 => frames * self.app.block_align as u64 / self.app.samples_per_block().max(1) as u64,
            _ => frames * self.app.block_align as u64,
        }
    }
}

/// The volume (0-65535 left, right) of a piece of device data: only what
/// the kernel's one volume for both cannot do.
pub fn balance(f: &WaveFormat, vol: (u32, u32), d: &mut [u8]) {
    let top = vol.0.max(vol.1);
    if f.channels != 2 || vol.0 == vol.1 || top == 0 {
        return;
    }
    let v = [vol.0, vol.1].map(|v| (v * 256 / top) as i32);
    if f.bits == 8 {
        for (i, b) in d.iter_mut().enumerate() {
            *b = (((*b as i32 - 128) * v[i & 1] >> 8) + 128) as u8;
        }
    } else {
        for (i, s) in d.chunks_exact_mut(2).enumerate() {
            let x = (i16::from_le_bytes([s[0], s[1]]) as i32 * v[i & 1] >> 8) as i16;
            s.copy_from_slice(&x.to_le_bytes());
        }
    }
}

/// The kernel's volume (0-100) for the louder side of a waveOutSetVolume
/// value.
pub fn kernel_volume(v: u32) -> u32 {
    ((v & 0xffff).max(v >> 16) * 100 + 32767) / 65535
}

/// MMTIME at `t` for a position of `bytes` in format `f`; the type asked
/// for stays when there is an answer in it, else becomes TIME_BYTES.
pub fn put_time(t: usize, f: &WaveFormat, bytes: u64) {
    let frames = || match f.tag {
        2 | 0x11 => bytes * f.samples_per_block() as u64 / f.block_align.max(1) as u64,
        _ => bytes / f.block_align.max(1) as u64,
    };
    let v = match rd16(t, 0) {
        1 => frames() * 1000 / f.rate.max(1) as u64,
        2 => frames(),
        4 => bytes,
        _ => {
            wr16(t, 0, 4);
            bytes
        }
    };
    // The union's place: after the type, 4 bytes in Win32, 2 in Win16
    // (whose caller, WIN16, moves it).
    wr(t, 4, v as u32);
}
