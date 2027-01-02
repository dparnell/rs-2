//! Which camera and mode fit what a page asks for:
//! <https://w3c.github.io/mediacapture-main/#dfn-selectsettings>. What no mode
//! has is made from a larger picture or a faster stream, as other browsers do.

use camera::device::Mode;

use crate::Camera;

/// A wish for a number.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Number {
    pub exact: Option<f64>,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub ideal: Option<f64>,
}

impl Number {
    fn least(&self) -> f64 {
        self.exact.unwrap_or(0.0).max(self.min.unwrap_or(0.0))
    }

    fn most(&self) -> f64 {
        self.exact.unwrap_or(f64::INFINITY).min(self.max.unwrap_or(f64::INFINITY))
    }

    /// Within what is required. (Rates and ratios are not exact: 30 pictures
    /// a second are an interval of 333333.)
    fn fits(&self, v: f64) -> bool {
        let near = v.abs() * 0.003;
        v + near >= self.least() && v - near <= self.most()
    }

    /// The value nearest to the wish, from 0 to `v`.
    fn limit(&self, v: f64) -> f64 {
        let want = if self.fits(v) { v } else { self.ideal.unwrap_or(v) };
        want.min(self.most()).max(self.least()).min(v)
    }

    fn distance(&self, v: f64) -> f64 {
        self.ideal.map_or(0.0, |i| apart(v, i))
    }
}

fn apart(a: f64, b: f64) -> f64 {
    if (a - b).abs() <= a.abs().max(b.abs()) * 0.003 { 0.0 } else { (a - b).abs() / a.abs().max(b.abs()) }
}

/// A wish for a name.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Name {
    pub exact: Vec<String>,
    pub ideal: Vec<String>,
}

impl Name {
    fn fits(&self, v: &str) -> bool {
        self.exact.is_empty() || self.exact.iter().any(|e| e == v)
    }

    fn distance(&self, v: &str) -> f64 {
        if self.ideal.is_empty() || self.ideal.iter().any(|i| i == v) { 0.0 } else { 1.0 }
    }
}

/// A page's constraints for a video track.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Wanted {
    pub width: Number,
    pub height: Number,
    pub aspect: Number,
    pub rate: Number,
    pub device: Name,
    pub group: Name,
    /// "user", "environment": USB cameras do not tell, so none has one.
    pub facing: Name,
    pub advanced: Vec<Wanted>,
}

/// A camera in a mode, and the pictures the page gets of it.
#[derive(Clone, Debug, PartialEq)]
pub struct Setting {
    pub camera: Camera,
    /// With the one interval.
    pub mode: Mode,
    pub width: u32,
    pub height: u32,
    /// Pictures a second.
    pub rate: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    /// There is no camera.
    None,
    /// None does this.
    Over(&'static str),
}

/// Pictures a second, as pages expect them: 30, not 30.00003.
fn rate(interval: u32) -> f64 {
    (1e9 / interval as f64).round() / 100.0
}

const NAMES: [&str; 7] = ["deviceId", "groupId", "facingMode", "width", "height", "aspectRatio", "frameRate"];

impl Wanted {
    fn checks(&self, s: &Setting) -> [bool; 7] {
        let (w, h) = (s.width as f64, s.height as f64);
        [
            self.device.fits(&s.camera.id),
            self.group.fits(&s.camera.group),
            self.facing.fits(""),
            self.width.fits(w),
            self.height.fits(h),
            self.aspect.fits(w / h),
            self.rate.fits(s.rate),
        ]
    }

    fn fits(&self, s: &Setting) -> bool {
        self.checks(s).iter().all(|c| *c)
    }

    fn distance(&self, s: &Setting) -> f64 {
        let (w, h) = (s.width as f64, s.height as f64);
        self.width.distance(w) + self.height.distance(h) + self.aspect.distance(w / h) + self.rate.distance(s.rate) + self.device.distance(&s.camera.id) + self.group.distance(&s.camera.group)
    }

    /// What browsers give who does not say: 640 x 480, 30 a second.
    fn usual(&self, s: &Setting) -> f64 {
        let size = self.width.ideal.is_none() && self.height.ideal.is_none();
        let size = if size { apart(s.width as f64, 640.0) + apart(s.height as f64, 480.0) } else { 0.0 };
        let rate = if self.rate.ideal.is_none() { apart(s.rate.min(30.0), 30.0) } else { 0.0 };
        size + rate
    }

    /// The setting with its pictures cut, made smaller or left out so that
    /// it fits better.
    fn adapt(&self, s: &Setting) -> Setting {
        let mut w = self.width.limit(s.width as f64);
        let mut h = self.height.limit(s.height as f64);
        if !self.aspect.fits(w / h) {
            let to = self.aspect.limit(f64::MAX).min(1e6);
            let to = if w / h < self.aspect.least() { self.aspect.least() } else { to };
            if w / h > to {
                w = self.width.limit(h * to).min(h * to);
            } else {
                h = self.height.limit(w / to).min(w / to);
            }
        }
        Setting { width: w.round().max(1.0) as u32, height: h.round().max(1.0) as u32, rate: self.rate.limit(s.rate), ..s.clone() }
    }
}

pub fn choose(cameras: &[Camera], wanted: &Wanted) -> Result<Setting, Refused> {
    let mut native = Vec::new();
    for c in cameras {
        for m in &c.modes {
            for &i in m.intervals.iter().filter(|i| **i > 0) {
                native.push(Setting { camera: c.clone(), mode: Mode { intervals: vec![i], ..m.clone() }, width: m.width, height: m.height, rate: rate(i) });
            }
        }
    }
    if native.is_empty() {
        return Err(Refused::None);
    }
    let fit = |all: &[Setting], w: &Wanted| all.iter().filter(|s| w.fits(s)).cloned().collect::<Vec<_>>();
    let mut left = fit(&native, wanted);
    if left.is_empty() {
        let made: Vec<Setting> = native.iter().map(|s| wanted.adapt(s)).collect();
        left = fit(&made, wanted);
        if left.is_empty() {
            // The first that no camera does, or that it does not with the rest.
            let never = (0..NAMES.len()).find(|&i| !made.iter().any(|s| wanted.checks(s)[i]));
            let rest = || (0..NAMES.len()).rev().find(|&i| made.iter().any(|s| !wanted.checks(s)[i]));
            return Err(Refused::Over(NAMES[never.or_else(rest).unwrap_or(0)]));
        }
    }
    for a in &wanted.advanced {
        let some = fit(&left, a);
        if !some.is_empty() {
            left = some;
        }
    }
    let key = |s: &Setting| (wanted.distance(s), wanted.usual(s), (s.mode.format == camera::MJPG) as u32, s.mode.width * s.mode.height);
    Ok(left.into_iter().min_by(|a, b| key(a).partial_cmp(&key(b)).unwrap_or(std::cmp::Ordering::Equal)).unwrap())
}

/// The sizes and rates that `c` can give, for getCapabilities().
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Most {
    pub width: u32,
    pub height: u32,
    pub rate: f64,
}

pub fn most(c: &Camera) -> Most {
    let m = || c.modes.iter();
    Most {
        width: m().map(|m| m.width).max().unwrap_or(1),
        height: m().map(|m| m.height).max().unwrap_or(1),
        rate: m().flat_map(|m| &m.intervals).filter(|i| **i > 0).min().map_or(1.0, |i| rate(*i)),
    }
}
