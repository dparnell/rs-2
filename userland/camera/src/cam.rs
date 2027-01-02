//! `\DEV\CAMERA$` (USBCAM.KMD) through DosDevIOCtl.

use alloc::vec::Vec;

use camera::device::{self, Control, Info, Mode, Picture};

/// The driver, open.
pub struct Driver(u32);

impl Drop for Driver {
    fn drop(&mut self) {
        unsafe { os2::DosClose(self.0) };
    }
}

impl Driver {
    /// An error if USBCAM.KMD is not loaded.
    pub fn open() -> Result<Driver, u32> {
        let (mut h, mut action) = (0, 0);
        // OPEN_ACTION_OPEN_IF_EXISTS; shared, for reading and writing.
        let rc = unsafe { os2::DosOpen(b"\\DEV\\CAMERA$\0".as_ptr(), &mut h, &mut action, 0, 0, 1, 0x42, core::ptr::null_mut()) };
        if rc == 0 { Ok(Driver(h)) } else { Err(rc) }
    }

    /// Call `function`; the bytes it gave back in `data`.
    pub fn call(&self, function: u32, params: &[u32], data: &mut [u8]) -> Result<usize, u32> {
        let mut p = device::bytes(params);
        let (mut np, mut nd) = (p.len() as u32, 0u32);
        let n = data.len() as u32;
        // (No pointer without bytes: an empty slice's goes nowhere.)
        let at = |b: &mut [u8]| if b.is_empty() { core::ptr::null_mut() } else { b.as_mut_ptr() };
        let rc = unsafe { os2::DosDevIOCtl(self.0, device::CATEGORY, function, at(&mut p), np, &mut np, at(data), n, &mut nd) };
        if rc == 0 { Ok(nd as usize) } else { Err(rc) }
    }

    /// How many cameras, and the number that changes with them.
    pub fn count(&self) -> Result<(u32, u32), u32> {
        let mut b = [0; 8];
        self.call(device::COUNT, &[], &mut b)?;
        let w = device::words(&b);
        Ok((w[0], w[1]))
    }

    pub fn cameras(&self) -> Vec<Info> {
        let mut b = [0; Info::SIZE];
        (0..).map_while(|i| self.call(device::INFO, &[i], &mut b).ok().and_then(|_| Info::from_bytes(&b))).collect()
    }

    pub fn modes(&self, camera: u32) -> Vec<Mode> {
        let mut b = [0; Mode::SIZE];
        (0..).map_while(|i| self.call(device::MODE, &[camera, i], &mut b).ok().and_then(|_| Mode::from_bytes(&b))).collect()
    }

    /// Watch `camera`: the viewer, and the mode it runs in.
    pub fn start(&self, camera: u32, m: &Mode) -> Result<(u32, Mode), u32> {
        let mut b = [0; 4 + Mode::SIZE];
        let interval = m.intervals.first().copied().unwrap_or(0);
        self.call(device::START, &[camera, m.format, m.width, m.height, interval], &mut b)?;
        let mode = Mode::from_bytes(&b[4..]).ok_or(device::ERROR_FAILED)?;
        Ok((device::words(&b[..4])[0], mode))
    }

    pub fn stop(&self, viewer: u32) {
        let _ = self.call(device::STOP, &[viewer], &mut []);
    }

    /// The newest picture after number `after`, waiting up to `ms` for it.
    pub fn wait(&self, viewer: u32, after: u32, ms: u32) -> Result<Picture, u32> {
        let mut b = [0; Picture::SIZE];
        self.call(device::WAIT, &[viewer, after, ms], &mut b)?;
        Picture::from_bytes(&b).ok_or(device::ERROR_FAILED)
    }

    /// A picture's bytes as the camera sent them, into `out`.
    pub fn read(&self, viewer: u32, p: &Picture, out: &mut Vec<u8>) -> Result<(), u32> {
        // (An IOCtl moves up to 1 MB.)
        const PIECE: usize = 512 * 1024;
        out.resize(p.size as usize, 0);
        let mut at = 0;
        while at < out.len() {
            let end = out.len().min(at + PIECE);
            match self.call(device::READ, &[viewer, p.number, at as u32], &mut out[at..end])? {
                0 => return Err(device::ERROR_FAILED),
                n => at += n,
            }
        }
        Ok(())
    }

    pub fn control(&self, camera: u32, control: u32) -> Result<Control, u32> {
        let mut b = [0; Control::SIZE];
        self.call(device::GET_CONTROL, &[camera, control], &mut b)?;
        Control::from_bytes(&b).ok_or(device::ERROR_FAILED)
    }

    pub fn set_control(&self, camera: u32, control: u32, value: i32) -> Result<(), u32> {
        self.call(device::SET_CONTROL, &[camera, control, value as u32], &mut []).map(|_| ())
    }
}

/// The mode to start with: the largest up to 1280 x 720 that is smooth
/// (24 a second), which every camera's own software would show too.
pub fn usual(modes: &[Mode]) -> Option<&Mode> {
    modes.iter().max_by_key(|m| {
        let area = m.width * m.height;
        let (fits, smooth) = (area <= 1280 * 720, m.rate10() >= 240);
        // Of two the same, the one that needs no decoding.
        (fits && smooth, fits, if fits { area } else { u32::MAX - area }, m.format != camera::MJPG)
    })
}
