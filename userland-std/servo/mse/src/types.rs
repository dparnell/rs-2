//! MIME types with codecs: what can be played.

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Support {
    No,
    /// The container is fine, the codecs are not told.
    Maybe,
    Probably,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Container {
    Mp4,
    WebM,
    Other,
}

pub struct Type {
    pub container: Container,
    pub essence: String,
    pub codecs: Vec<String>,
    parameters: Vec<(String, String)>,
}

/// `video/mp4; codecs="avc1.4d401f, mp4a.40.2"` in its parts.
pub fn parse(s: &str) -> Option<Type> {
    let mut parts = Vec::new();
    let (mut quoted, mut from) = (false, 0);
    for (i, c) in s.char_indices() {
        match c {
            '"' => quoted = !quoted,
            ';' if !quoted => {
                parts.push(&s[from..i]);
                from = i + 1;
            }
            _ => {}
        }
    }
    parts.push(&s[from..]);
    let essence = parts[0].trim().to_ascii_lowercase();
    let (kind, sub) = essence.split_once('/')?;
    if kind.is_empty() || sub.is_empty() || essence.contains(char::is_whitespace) {
        return None;
    }
    let parameters: Vec<_> = parts[1..]
        .iter()
        .filter_map(|p| p.split_once('='))
        .map(|(n, v)| (n.trim().to_ascii_lowercase(), v.trim().trim_matches('"').to_string()))
        .collect();
    let codecs = parameters.iter().find(|p| p.0 == "codecs").map_or("", |p| &p.1);
    let codecs = codecs.split(',').map(str::trim).filter(|c| !c.is_empty()).map(str::to_string).collect();
    let container = match &*essence {
        "video/mp4" | "audio/mp4" | "audio/x-m4a" | "video/x-m4v" => Container::Mp4,
        "video/webm" | "audio/webm" => Container::WebM,
        _ => Container::Other,
    };
    Some(Type { container, essence, codecs, parameters })
}

/// FFmpeg's decoder for a codec as pages name it. Only what plays well
/// enough here: AV1 and HEVC, whose software decoders are much slower than
/// the others', are not among them.
pub fn decoder(codec: &str) -> Option<&'static str> {
    let c = codec.to_ascii_lowercase();
    let mut dots = c.split('.');
    let name = dots.next()?;
    match name {
        // Baseline, main and high: 8 bits, 4:2:0.
        "avc1" | "avc3" => match dots.next() {
            None => Some("h264"),
            Some(p) if ["42", "4d", "58", "64"].iter().any(|x| p.starts_with(x)) => Some("h264"),
            _ => None,
        },
        "vp8" | "vp08" => Some("vp8"),
        // Profile 0. (`vp9.0` is an old way to write it.)
        "vp9" => matches!(dots.next(), None | Some("0" | "00")).then_some("vp9"),
        "vp09" => {
            let v: Vec<_> = dots.collect();
            // Profile, level, depth, subsampling, primaries, transfer.
            (v.first() == Some(&"00") && !matches!(v.get(5), Some(&("16" | "18")))).then_some("vp9")
        }
        "opus" => Some("opus"),
        "vorbis" => Some("vorbis"),
        "flac" => Some("flac"),
        "mp3" => Some("mp3"),
        "mp4a" => match (dots.next(), dots.next()) {
            (Some("40"), Some("2" | "02" | "5" | "05" | "29")) => Some("aac"),
            (Some("40"), Some("34")) | (Some("69" | "6b"), None) => Some("mp3"),
            (Some("66" | "67" | "68"), None) => Some("aac"),
            _ => None,
        },
        "1" => Some("pcm_s16le"),
        _ => None,
    }
}

fn fits(container: Container, decoder: &str) -> bool {
    match container {
        Container::Mp4 => ["h264", "vp9", "opus", "flac", "mp3", "aac"].contains(&decoder),
        Container::WebM => ["vp8", "vp9", "opus", "vorbis"].contains(&decoder),
        Container::Other => true,
    }
}

/// Files, for canPlayType.
pub fn file(s: &str) -> Support {
    let Some(t) = parse(s) else { return Support::No };
    let known = match &*t.essence {
        "video/mp4" | "audio/mp4" | "audio/x-m4a" | "video/x-m4v" | "video/webm" | "audio/webm" => true,
        "audio/mpeg" | "audio/mp3" | "audio/aac" | "audio/flac" | "audio/x-flac" => true,
        "audio/ogg" | "application/ogg" | "video/ogg" => true,
        "audio/wav" | "audio/wave" | "audio/x-wav" => true,
        _ => false,
    };
    if !known {
        return Support::No;
    }
    if t.codecs.is_empty() {
        return match &*t.essence {
            "audio/mpeg" | "audio/mp3" | "audio/flac" | "audio/x-flac" | "audio/aac" => Support::Probably,
            _ => Support::Maybe,
        };
    }
    match t.codecs.iter().all(|c| decoder(c).is_some_and(|d| fits(t.container, d))) {
        true => Support::Probably,
        false => Support::No,
    }
}

/// Media Source Extensions, for isTypeSupported and addSourceBuffer: the
/// container, and codecs told. YouTube adds what it wants to know of a
/// size or speed (`width=3840; framerate=60`), and tries nonsense to see
/// whether it is looked at.
pub fn segments(s: &str) -> Option<Type> {
    let t = parse(s)?;
    if t.container == Container::Other || t.codecs.is_empty() {
        return None;
    }
    if !t.codecs.iter().all(|c| decoder(c).is_some_and(|d| fits(t.container, d))) {
        return None;
    }
    let video = |c: &String| matches!(decoder(c), Some("h264" | "vp8" | "vp9"));
    if t.essence.starts_with("audio/") && t.codecs.iter().any(video) {
        return None;
    }
    for (n, v) in &t.parameters {
        let limit = |max: f64| v.parse::<f64>().is_ok_and(|v| v > 0.0 && v <= max);
        let ok = match &**n {
            "width" => limit(4096.0),
            "height" => limit(2304.0),
            "framerate" => limit(60.5),
            "bitrate" => limit(100e6),
            "channels" => limit(8.0),
            "eotf" => v == "bt709",
            "cryptoblockformat" => false,
            _ => true,
        };
        if !ok {
            return None;
        }
    }
    Some(t)
}
