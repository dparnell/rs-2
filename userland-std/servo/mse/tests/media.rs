//! Run by test.sh, which makes the media.
use std::fs;
use std::path::PathBuf;

use mse::source::{seconds, time};
use mse::types::{self, Support};
use mse::{Cursor, Kind, Next, Source};

fn media(name: &str) -> (Vec<u8>, Vec<(char, f64, f64, usize, bool)>) {
    let dir = PathBuf::from(std::env::var("MSE_MEDIA").expect("run test.sh"));
    let probe = fs::read_to_string(dir.join(format!("{name}.txt"))).unwrap();
    let packets = probe.lines().map(|l| {
        let f: Vec<_> = l.split(',').collect();
        let t = |s: &str| s.parse().unwrap_or(f64::NAN);
        (f[0].chars().next().unwrap(), t(f[1]), t(f[2]), f[3].parse().unwrap(), f[4].starts_with('K'))
    });
    (fs::read(dir.join(name)).unwrap(), packets.collect())
}

/// Appends in pieces of `piece` bytes.
fn load(s: &Source, id: u32, data: &[u8], piece: usize) {
    for p in data.chunks(piece) {
        s.append(id, p).unwrap();
    }
}

fn play(s: &Source, kind: Kind, from: f64) -> Vec<mse::Frame> {
    let mut c = Cursor::at(time(from));
    let mut out = Vec::new();
    while let Next::Frame(f) | Next::Jump(f) = s.next(kind, &mut c) {
        out.push(f);
    }
    out
}

const TYPES: &[(&str, &str)] = &[
    ("h264.mp4", "video/mp4; codecs=\"avc1.64000d\""),
    ("aac.mp4", "audio/mp4; codecs=\"mp4a.40.2\""),
    ("both.mp4", "video/mp4; codecs=\"avc1.64000d, mp4a.40.2\""),
    ("vp9.mp4", "video/mp4; codecs=\"vp09.00.10.08\""),
    ("opus.mp4", "audio/mp4; codecs=\"opus\""),
    ("vp9.webm", "video/webm; codecs=\"vp9\""),
    ("live.webm", "video/webm; codecs=\"vp9\""),
    ("opus.webm", "audio/webm; codecs=\"opus\""),
    ("both.webm", "video/webm; codecs=\"vp8, opus\""),
];

#[test]
fn same_frames_as_ffprobe() {
    for (name, mime) in TYPES {
        for piece in [usize::MAX, 4096, 7] {
            let (data, packets) = media(name);
            let s = Source::default();
            let id = s.add(mime).unwrap();
            load(&s, id, &data, piece);
            s.set_ended(true);
            for (kind, c) in [(Kind::Video, 'v'), (Kind::Audio, 'a')] {
                // (The codec's delay before 0 is not kept.)
                let want: Vec<_> = packets.iter().filter(|p| p.0 == c && p.1 > -0.0001).collect();
                let mut got = play(&s, kind, 0.0);
                got.retain(|f| f.pts > -100);
                assert_eq!(got.len(), want.len(), "{name} {kind:?} in pieces of {piece}");
                for (g, w) in got.iter().zip(want) {
                    assert!((seconds(g.pts) - w.1).abs() < 0.0015, "{name}: {} {}", seconds(g.pts), w.1);
                    assert_eq!((g.data.len(), g.key), (w.3, w.4), "{name}");
                }
            }
            let r = s.ranges();
            assert_eq!(r.len(), 1, "{name}: {r:?}");
            assert!(r[0].start < 0.03 && (r[0].end - 6.0).abs() < 0.06, "{name}: {r:?}");
        }
    }
}

#[test]
fn seek_starts_at_key_frame() {
    let (data, _) = media("h264.mp4");
    let s = Source::default();
    let id = s.add(TYPES[0].1).unwrap();
    load(&s, id, &data, 9999);
    let f = play(&s, Kind::Video, 3.0);
    assert!(f[0].key && f[0].pts == 2_000_000);
    assert!(matches!(s.next(Kind::Video, &mut Cursor::at(time(9.0))), Next::Wait));
    s.set_ended(true);
    assert!(matches!(s.next(Kind::Video, &mut Cursor::at(time(9.0))), Next::End));
}

#[test]
fn another_quality_in_the_middle() {
    let s = Source::default();
    let id = s.add(TYPES[0].1).unwrap();
    load(&s, id, &media("h264.mp4").0, usize::MAX);
    // The player is at 2.5 s when 2.0 to 6.0 (key frames every second)
    // comes in another size.
    let mut c = Cursor::at(0);
    while let Next::Frame(f) = s.next(Kind::Video, &mut c) {
        if f.pts >= 2_500_000 {
            break;
        }
    }
    s.set_window(id, 2.0, f64::INFINITY);
    load(&s, id, &media("h264b.mp4").0, usize::MAX);
    let r = s.buffer_ranges(id);
    assert_eq!(r.len(), 1, "{r:?}");
    let Next::Jump(f) = s.next(Kind::Video, &mut c) else { panic!("no jump") };
    assert!(f.key && f.pts == 2_000_000 && f.desc.width == 640, "{} {}", f.pts, f.desc.width);
    let all = play(&s, Kind::Video, 0.0);
    assert_eq!(all.len(), 150);
    assert!(all.iter().all(|f| (f.pts >= 2_000_000) == (f.desc.width == 640)));
}

#[test]
fn remove_takes_the_dependent_frames() {
    let s = Source::default();
    let id = s.add(TYPES[0].1).unwrap();
    load(&s, id, &media("h264.mp4").0, usize::MAX);
    s.remove(id, 1.0, 3.0);
    // Key frames are at 0, 2 and 4.
    let r = s.buffer_ranges(id);
    assert_eq!(r.len(), 2, "{r:?}");
    assert!((r[0].end - 1.0).abs() < 0.13 && r[1].start == 4.0, "{r:?}");
    s.remove(id, 0.0, f64::INFINITY);
    assert!(s.buffer_ranges(id).is_empty());
}

#[test]
fn offsets_and_sequences() {
    let (data, _) = media("vp9.webm");
    let s = Source::default();
    let id = s.add("video/webm; codecs=vp9").unwrap();
    s.set_offset(id, 10.0);
    load(&s, id, &data, usize::MAX);
    s.reset_parser(id);
    assert_eq!(s.buffer_ranges(id).len(), 1);
    assert!((s.buffer_ranges(id)[0].start - 10.0).abs() < 0.001);
    s.set_sequence(id, true);
    load(&s, id, &data, usize::MAX);
    s.set_ended(true);
    let r = s.buffer_ranges(id);
    assert!(r.len() == 1 && (r[0].end - 22.0).abs() < 0.1, "{r:?}");
}

#[test]
fn abort_forgets_half_a_segment() {
    let (data, _) = media("h264.mp4");
    let s = Source::default();
    let id = s.add(TYPES[0].1).unwrap();
    load(&s, id, &data[..data.len() / 2], usize::MAX);
    s.reset_parser(id);
    load(&s, id, &data, usize::MAX);
    assert_eq!(play(&s, Kind::Video, 0.0).len(), 150);
}

#[test]
fn errors() {
    let s = Source::default();
    let id = s.add(TYPES[0].1).unwrap();
    assert!(s.append(id, b"this is not a film at all").is_err());
    let id = s.add(TYPES[2].1).unwrap();
    assert!(s.append(id, &media("plain.mp4").0).is_err());
    // Damaged bytes: anything but a panic.
    let mut x = 12345u32;
    for (name, mime) in TYPES {
        for _ in 0..60 {
            let (mut data, _) = media(name);
            data.truncate(60_000);
            for _ in 0..12 {
                x = x.wrapping_mul(1664525).wrapping_add(1013904223);
                let at = x as usize % data.len().min(3000);
                data[at] = (x >> 16) as u8;
            }
            let s = Source::default();
            let id = s.add(mime).unwrap();
            let _ = s.append(id, &data);
            s.set_ended(true);
            play(&s, Kind::Video, 0.0);
            s.ranges();
        }
    }
}

#[test]
fn quota() {
    let (data, _) = media("h264.mp4");
    let s = Source::default();
    let id = s.add(TYPES[0].1).unwrap();
    let mut n = 0;
    while s.make_room(id, data.len()) {
        s.set_offset(id, n as f64 * 6.0);
        load(&s, id, &data, usize::MAX);
        n += 1;
        assert!(n < 5000);
    }
    s.set_position(time(n as f64 * 6.0 - 1.0));
    assert!(s.make_room(id, data.len()));
    assert!(s.buffer_ranges(id)[0].start > 0.0);
}

#[test]
fn mime_types() {
    assert!(types::segments("video/webm; codecs=\"vp9\"; width=1920; framerate=30").is_some());
    assert!(types::segments("video/webm; codecs=\"vp09.02.51.10.01.09.16.09.00\"").is_none());
    assert!(types::segments("video/mp4; codecs=\"av01.0.05M.08\"").is_none());
    assert!(types::segments("video/mp4; codecs=\"avc1.4d401f\"; width=99999").is_none());
    assert!(types::segments("video/mp4").is_none());
    assert!(types::segments("audio/mp4; codecs=\"avc1.4d401f\"").is_none());
    assert_eq!(types::file("video/mp4; codecs=\"avc1.42E01E, mp4a.40.2\""), Support::Probably);
    assert_eq!(types::file("video/webm"), Support::Maybe);
    assert_eq!(types::file("audio/mpeg"), Support::Probably);
    assert_eq!(types::file("application/octet-stream"), Support::No);
    assert_eq!(types::file("nonsense"), Support::No);
}
