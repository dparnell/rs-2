use crate::codec::{Kind, decode, identify};
use crate::format::*;
use crate::{Frame, encode, ops};

fn picture(pf: Pf) -> Frame {
    let mut f = Frame::new(37, 21, BGRA32).unwrap();
    for y in 0..21u32 {
        for x in 0..37usize {
            let a = if x < 5 { 0 } else { 255 - (y * 3) as u8 };
            f.row_mut(y)[x * 4..x * 4 + 4].copy_from_slice(&[(x * 6) as u8, (y * 12) as u8, 200, a]);
        }
    }
    let pal = if pf.indexed() { ops::made_palette(&f, 1 << pf.bpp(), false) } else { vec![] };
    f.to(pf, &pal).unwrap()
}

#[test]
fn guids() {
    for p in ALL {
        assert_eq!(Pf::of_guid(&p.guid()), Some(p));
        assert!(p.bpp() > 0);
        for c in 0..p.channels() {
            let n: u32 = p.mask(c).unwrap().iter().map(|b| b.count_ones()).sum();
            assert!(n > 0, "{p:?}");
        }
    }
}

#[test]
fn every_format_there_and_back() {
    for p in ALL {
        let pal: Vec<u32> = if p.indexed() { ops::fixed_palette(12, false)[..1 << p.bpp()].to_vec() } else { vec![] };
        // White and black survive every format.
        for c in [[0xffff; 4], [0, 0, 0, 0xffff]] {
            if p == ALPHA8 || p.indexed() {
                continue;
            }
            let mut d = [0u8; 16];
            put(&mut d, p, &pal, 0, c);
            assert_eq!(get(&d, p, &pal, 0), c, "{p:?}");
        }
    }
    // The quick ways and the general one agree.
    for s in [BGRA32, BGR24, GRAY8, BGR32, INDEXED8, INDEXED4] {
        let f = picture(s);
        for d in [BGR32, BGRA32, PBGRA32] {
            let o = f.to(d, &[]).unwrap();
            for y in 0..f.h {
                for x in 0..f.w as usize {
                    let mut e = [0u8; 4];
                    put(&mut e, d, &[], 0, get(f.row(y), s, &f.pal, x));
                    if d == BGR32 && s == BGRA32 {
                        e[3] = 255;
                    }
                    let g = &o.row(y)[x * 4..x * 4 + 4];
                    assert!(e.iter().zip(g).all(|(a, b)| a.abs_diff(*b) <= 1), "{s:?} {d:?} {e:?} {g:?}");
                }
            }
        }
    }
}

#[test]
fn png_there_and_back() {
    for p in ALL {
        let f = picture(p);
        let b = encode::encode(Kind::Png, &f, 90).unwrap();
        let (k, v) = decode(&b).unwrap();
        assert_eq!(k, Kind::Png);
        let want = encode::file_format(Kind::Png, p);
        assert_eq!(v[0].pf, want);
        let e = f.to(want, &f.pal).unwrap();
        let n = (f.w * want.bpp()).div_ceil(8) as usize;
        for y in 0..f.h {
            assert_eq!(v[0].row(y)[..n], e.row(y)[..n], "{p:?}");
        }
        assert!((v[0].dpi.0 - 96.0).abs() < 0.1);
    }
}

#[test]
fn other_files() {
    for k in [Kind::Bmp, Kind::Gif, Kind::Tiff, Kind::Jpeg] {
        for p in [BGR24, INDEXED8, BGRA32, GRAY8, INDEXED1, PBGRA32, RGBA64] {
            let f = picture(p);
            let b = encode::encode(k, &f, 95).unwrap();
            assert_eq!(identify(&b), Some(k));
            let (_, v) = decode(&b).unwrap();
            assert_eq!((v[0].w, v[0].h), (f.w, f.h), "{k:?} {p:?}");
            if p == BGR24 && k != Kind::Gif {
                let (a, c) = (f.to(BGR24, &[]).unwrap(), v[0].to(BGR24, &[]).unwrap());
                let d = a.data.iter().zip(&c.data).map(|(a, b)| a.abs_diff(*b) as u32).sum::<u32>() / a.data.len() as u32;
                assert!(d < 12, "{k:?} {d}");
            }
        }
    }
}

#[test]
fn scaling() {
    let f = picture(BGRA32);
    for m in 0..4 {
        for (w, h) in [(1, 1), (37, 21), (100, 64), (12, 9), (5, 50)] {
            let o = ops::scale(&f, w, h, m).unwrap();
            assert_eq!((o.w, o.h), (w, h));
            if (w, h) == (37, 21) {
                assert_eq!(o.data, f.data, "mode {m}");
            }
            // Red is the same everywhere, so it stays.
            assert!(o.data.chunks_exact(4).all(|p| p[2].abs_diff(200) <= 1), "mode {m} {w}x{h}");
        }
    }
    let i = picture(INDEXED4);
    let o = ops::scale(&i, 74, 42, ops::FANT).unwrap();
    for y in 0..42 {
        for x in 0..74 {
            assert_eq!(get(o.row(y), INDEXED4, &o.pal, x), get(i.row(y / 2), INDEXED4, &i.pal, x / 2));
        }
    }
}

#[test]
fn turning() {
    // 3 by 2: (0,0) goes to the top right corner when turned by 90.
    assert_eq!(ops::turned(1, 0, 3, 2, 1), (0, 0));
    assert_eq!(ops::turned(2, 1, 3, 2, 2), (0, 0));
    assert_eq!(ops::turned(0, 2, 3, 2, 3), (0, 0));
    assert_eq!(ops::turned(2, 0, 3, 2, 8), (0, 0));
    assert_eq!(ops::turned(0, 1, 3, 2, 16), (0, 0));
}

/// Pictures another program made (macOS's sips).
#[test]
fn sips_files() {
    let dir = std::env::temp_dir().join("rs2-wic-test");
    std::fs::create_dir_all(&dir).unwrap();
    let f = picture(BGR24);
    let src = dir.join("a.png");
    std::fs::write(&src, encode::encode(Kind::Png, &f, 90).unwrap()).unwrap();
    for (fmt, ext) in [("png", "b.png"), ("jpeg", "b.jpg"), ("gif", "b.gif"), ("tiff", "b.tif"), ("bmp", "b.bmp"), ("com.microsoft.ico", "b.ico")] {
        let out = dir.join(ext);
        let Ok(r) = std::process::Command::new("sips").args(["-s", "format", fmt]).arg(&src).arg("--out").arg(&out).output() else { return };
        if !r.status.success() || !out.exists() {
            continue;
        }
        let (_, v) = decode(&std::fs::read(&out).unwrap()).unwrap_or_else(|e| panic!("{ext}: {e:?}"));
        assert!(v.iter().any(|v| (v.w, v.h) == (37, 21)) || ext == "b.ico", "{ext}");
    }
}

#[test]
fn damage() {
    for k in [Kind::Png, Kind::Bmp, Kind::Gif, Kind::Tiff, Kind::Jpeg] {
        let b = encode::encode(k, &picture(INDEXED8), 90).unwrap();
        for i in 0..b.len() {
            let mut c = b.clone();
            c[i] ^= 0xff;
            let _ = decode(&c);
            let _ = decode(&b[..i]);
        }
    }
}
