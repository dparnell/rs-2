//! ImageAttributes: what is done to a picture's colours.

use crate::*;

#[derive(Clone, Default)]
struct Adjust {
    matrix: Option<[[f32; 5]; 5]>,
    /// For greys, where they have their own: ColorMatrixFlags 1 (none), 2.
    flags: u32,
    grey: [[f32; 5]; 5],
    gamma: Option<f32>,
    threshold: Option<f32>,
    keys: Option<(u32, u32)>,
    remap: Vec<(u32, u32)>,
    none: bool,
}

/// One for each ColorAdjustType: default, bitmap, brush, pen, text.
#[derive(Clone, Default)]
pub struct Attrs {
    kinds: [Adjust; 5],
    pub wrap: u32,
    pub outside: u32,
    pub clamp: i32,
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipCreateImageAttributes(o: *mut *mut Attrs) -> Status {
    give(o, Attrs { wrap: 4, ..Default::default() })
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipCloneImageAttributes(a: *mut Attrs, o: *mut *mut Attrs) -> Status {
    give(o, get!(a).clone())
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipDisposeImageAttributes(a: *mut Attrs) -> Status {
    free(a)
}

macro_rules! kind {
    ($a:expr, $k:expr) => {
        match get!($a).kinds.get_mut($k as usize) {
            Some(k) => k,
            None => return INVALID,
        }
    };
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipSetImageAttributesToIdentity(a: *mut Attrs, k: u32) -> Status {
    *kind!(a, k) = Adjust { none: true, ..Default::default() };
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipResetImageAttributes(a: *mut Attrs, k: u32) -> Status {
    *kind!(a, k) = Adjust::default();
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipSetImageAttributesColorMatrix(a: *mut Attrs, k: u32, on: i32, m: *const [[f32; 5]; 5], grey: *const [[f32; 5]; 5], flags: u32) -> Status {
    let k = kind!(a, k);
    if on == 0 {
        k.matrix = None;
        return OK;
    }
    let Some(m) = (unsafe { m.as_ref() }) else { return INVALID };
    k.matrix = Some(*m);
    k.flags = flags;
    k.grey = unsafe { grey.as_ref() }.copied().unwrap_or(*m);
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipSetImageAttributesThreshold(a: *mut Attrs, k: u32, on: i32, t: f32) -> Status {
    kind!(a, k).threshold = (on != 0).then_some(t);
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipSetImageAttributesGamma(a: *mut Attrs, k: u32, on: i32, g: f32) -> Status {
    kind!(a, k).gamma = (on != 0 && g > 0.0).then_some(g);
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipSetImageAttributesNoOp(a: *mut Attrs, k: u32, on: i32) -> Status {
    kind!(a, k).none = on != 0;
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipSetImageAttributesColorKeys(a: *mut Attrs, k: u32, on: i32, lo: u32, hi: u32) -> Status {
    kind!(a, k).keys = (on != 0).then_some((lo, hi));
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipSetImageAttributesOutputChannel(a: *mut Attrs, k: u32, _on: i32, _flags: u32) -> Status {
    let _ = kind!(a, k);
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipSetImageAttributesOutputChannelColorProfile(a: *mut Attrs, k: u32, _on: i32, _name: *const u16) -> Status {
    let _ = kind!(a, k);
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipSetImageAttributesRemapTable(a: *mut Attrs, k: u32, on: i32, n: i32, m: *const [u32; 2]) -> Status {
    let k = kind!(a, k);
    k.remap = if on != 0 { many(m, n).unwrap_or(&[]).iter().map(|m| (m[0], m[1])).collect() } else { Vec::new() };
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipSetImageAttributesWrapMode(a: *mut Attrs, wrap: u32, color: u32, clamp: i32) -> Status {
    let a = get!(a);
    (a.wrap, a.outside, a.clamp) = (wrap, color, clamp);
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipSetImageAttributesCachedBackground(a: *mut Attrs, _on: i32) -> Status {
    let _ = get!(a);
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetImageAttributesAdjustedPalette(a: *mut Attrs, p: *mut u32, k: u32) -> Status {
    let a = get!(a);
    if p.is_null() {
        return INVALID;
    }
    // Its flags, how many, the colours.
    let n = unsafe { p.add(1).read_unaligned() }.min(256) as usize;
    let c = unsafe { core::slice::from_raw_parts_mut(p.add(2), n) };
    a.apply(k, c);
    OK
}

impl Attrs {
    /// Change colours (not premultiplied) as for things of kind `k`.
    pub fn apply(&self, k: u32, c: &mut [u32]) {
        let own = &self.kinds[(k as usize).min(4)];
        let a = if own.none { return } else if own.any() { own } else { &self.kinds[0] };
        if a.none || !a.any() {
            return;
        }
        // Pictures have runs of one colour.
        let mut last = (0u32, 0u32);
        last.1 = a.one(0);
        for c in c {
            if *c != last.0 {
                last = (*c, a.one(*c));
            }
            *c = last.1;
        }
    }
}

impl Adjust {
    fn any(&self) -> bool {
        self.matrix.is_some() || self.gamma.is_some() || self.threshold.is_some() || self.keys.is_some() || !self.remap.is_empty()
    }

    fn one(&self, mut c: u32) -> u32 {
        if let Some(&(_, to)) = self.remap.iter().find(|r| r.0 == c) {
            c = to;
        }
        let ch = |c: u32, s: u32| c >> s & 255;
        if let Some((lo, hi)) = self.keys
            && [16, 8, 0].iter().all(|&s| (ch(lo, s)..=ch(hi, s)).contains(&ch(c, s)))
        {
            return 0;
        }
        let mut v = [ch(c, 16), ch(c, 8), ch(c, 0), ch(c, 24)].map(|v| v as f32 / 255.0);
        if let Some(m) = &self.matrix {
            let grey = v[0] == v[1] && v[1] == v[2];
            let m = match (grey, self.flags) {
                (true, 1) => None,
                (true, 2) => Some(&self.grey),
                _ => Some(m),
            };
            if let Some(m) = m {
                let mut o = [0f32; 4];
                for (j, o) in o.iter_mut().enumerate() {
                    *o = ((0..4).map(|i| v[i] * m[i][j]).sum::<f32>() + m[4][j]).clamp(0.0, 1.0);
                }
                v = o;
            }
        }
        if let Some(g) = self.gamma {
            (0..3).for_each(|i| v[i] = libm::powf(v[i], g));
        }
        if let Some(t) = self.threshold {
            (0..3).for_each(|i| v[i] = if v[i] > t { 1.0 } else { 0.0 });
        }
        let f = |i: usize| (v[i] * 255.0 + 0.5) as u32;
        f(3) << 24 | f(0) << 16 | f(1) << 8 | f(2)
    }
}
