//! Two cameras for the tests: grey pictures whose shade is their number.
//! The second one is always busy.

use std::sync::atomic::{AtomicI32, AtomicU32, Ordering};
use std::time::Duration;

use camera::device::{self, Info, Mode, Picture};

/// How many viewers there are now.
pub static ON: AtomicI32 = AtomicI32::new(0);
/// The camera was pulled out.
pub static GONE: AtomicU32 = AtomicU32::new(0);

pub struct Driver;

impl Driver {
    pub fn open() -> Result<Driver, u32> {
        Ok(Driver)
    }

    pub fn changes(&self) -> Result<u32, u32> {
        Ok(GONE.load(Ordering::SeqCst))
    }

    pub fn cameras(&self) -> Vec<Info> {
        ["Test camera", "Busy camera"].iter().zip(7..).map(|(n, camera)| Info { camera, vendor: 1, product: 2, name: n.to_string(), ..Default::default() }).collect()
    }

    pub fn modes(&self, _: u32) -> Vec<Mode> {
        let m = |format, width, height, intervals: &[u32]| Mode { format, width, height, intervals: intervals.to_vec() };
        vec![
            m(camera::YUY2, 640, 480, &[333_333, 666_666]),
            m(camera::GREY, 64, 48, &[10_000_000 / 100]),
            m(camera::MJPG, 1280, 720, &[333_333]),
            m(camera::YUY2, 1280, 720, &[1_000_000]),
            m(camera::MJPG, 1920, 1080, &[333_333]),
        ]
    }

    pub fn start(&self, camera: u32, m: &Mode) -> Result<(u32, Mode), u32> {
        if camera != 7 {
            return Err(device::ERROR_BUSY);
        }
        ON.fetch_add(1, Ordering::SeqCst);
        Ok((1, Mode { format: camera::GREY, ..m.clone() }))
    }

    pub fn stop(&self, _: u32) {
        ON.fetch_sub(1, Ordering::SeqCst);
    }

    pub fn wait(&self, _: u32, after: u32, _: u32) -> Result<Picture, u32> {
        std::thread::sleep(Duration::from_millis(5));
        if GONE.load(Ordering::SeqCst) != 0 {
            return Err(device::ERROR_GONE);
        }
        Ok(Picture { number: after + 1, size: 1, ..Default::default() })
    }

    pub fn read(&self, _: u32, p: &Picture, out: &mut Vec<u8>) -> Result<(), u32> {
        out.clear();
        out.resize(1920 * 1080, p.number as u8);
        Ok(())
    }
}
