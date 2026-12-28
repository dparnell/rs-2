//! The commands and their keywords.

use crate::Arg::{self, *};
use crate::*;

/// A keyword, its flags, and what comes after it.
pub(crate) type Word = (&'static str, u32, Arg);

pub(crate) struct Verb {
    pub name: &'static str,
    pub msg: u32,
    /// A device's name follows.
    pub device: bool,
    /// Longer keywords stand before the ones they start with.
    pub words: &'static [Word],
}

pub(crate) const COMMON: &[Word] = &[("notify", NOTIFY, None), ("wait", WAIT, None)];

const fn v(name: &'static str, msg: u32, words: &'static [Word]) -> Verb {
    Verb { name, msg, device: true, words }
}

const TIME_FORMATS: &[(&str, u32)] = &[
    ("milliseconds", FORMAT_MS),
    ("ms", FORMAT_MS),
    ("hms", FORMAT_HMS),
    ("msf", FORMAT_MSF),
    ("frames", FORMAT_FRAMES),
    ("smpte 24", 4),
    ("smpte 25", 5),
    ("smpte 30 drop", 7),
    ("smpte 30", 6),
    ("bytes", FORMAT_BYTES),
    ("samples", FORMAT_SAMPLES),
    ("tmsf", FORMAT_TMSF),
    ("song pointer", FORMAT_SONGPTR),
];

/// ShowWindow's numbers.
const STATES: &[(&str, u32)] = &[
    ("hide", 0),
    ("show normal", 1),
    ("normal", 1),
    ("show minimized", 2),
    ("show maximized", 3),
    ("maximize", 3),
    ("show no activate", 4),
    ("show min noactive", 7),
    ("no action", 7),
    ("show na", 8),
    ("show", 5),
    ("minimize", 6),
    ("restore", 9),
];

const STYLES: &[(&str, u32)] = &[("overlapped", 0x00cf_0000), ("popup", 0x8088_0000), ("child", 0x4000_0000)];
/// "set x input 1": or any device.
const ITEM: u32 = 0x100;

const STATUS_WORDS: &[Word] = &[
    ("start position", ITEM | 0x200, Item(2, 2)),
    ("length", ITEM, Item(2, 1)),
    ("position", ITEM, Item(2, 2)),
    ("number of tracks", ITEM, Item(2, 3)),
    ("mode", ITEM, Item(2, 4)),
    ("media present", ITEM, Item(2, 5)),
    ("time format", ITEM, Item(2, 6)),
    ("ready", ITEM, Item(2, 7)),
    ("current track", ITEM, Item(2, 8)),
    ("track", 0x10, Int(3)),
    // waveaudio (the numbers mean other things to other devices: `parse`'s
    // caller knows the device, see `for_type`).
    ("formattag", ITEM, Item(2, WAVE | 0x4001)),
    ("channels", ITEM, Item(2, WAVE | 0x4002)),
    ("samplespersec", ITEM, Item(2, WAVE | 0x4003)),
    ("avgbytespersec", ITEM, Item(2, WAVE | 0x4004)),
    ("bytespersec", ITEM, Item(2, WAVE | 0x4004)),
    ("alignment", ITEM, Item(2, WAVE | 0x4005)),
    ("bitspersample", ITEM, Item(2, WAVE | 0x4006)),
    ("level", ITEM, Item(2, WAVE | 0x4007)),
    // sequencer
    ("tempo", ITEM, Item(2, SEQ | 0x4002)),
    ("port", ITEM, Item(2, SEQ | 0x4003)),
    ("slave", ITEM, Item(2, SEQ | 0x4007)),
    ("master", ITEM, Item(2, SEQ | 0x4008)),
    ("offset", ITEM, Item(2, SEQ | 0x4009)),
    ("division type", ITEM, Item(2, SEQ | 0x400a)),
    // cdaudio
    ("type", ITEM, Item(2, CD | 0x4001)),
    // digital video
    ("window handle", ITEM, Item(2, VIDEO | 0x4001)),
    ("window visible", ITEM, Item(2, VIDEO | 0x4021)),
    ("window minimized", ITEM, Item(2, VIDEO | 0x4022)),
    ("window maximized", ITEM, Item(2, VIDEO | 0x4023)),
    ("speed", ITEM, Item(2, VIDEO | 0x4003)),
    ("palette handle", ITEM, Item(2, VIDEO | 0x4004)),
    ("nominal frame rate", ITEM | 0x2_0000, Item(2, VIDEO | 0x400e)),
    ("frame rate", ITEM, Item(2, VIDEO | 0x400e)),
    ("left volume", ITEM | 0x8_0000, Item(2, VIDEO | 0x4019)),
    ("right volume", ITEM | 0x10_0000, Item(2, VIDEO | 0x4019)),
    ("volume", ITEM, Item(2, VIDEO | 0x4019)),
    ("audio", ITEM, Item(2, VIDEO | 0x4014)),
    ("video", ITEM, Item(2, VIDEO | 0x4018)),
    ("seek exactly", ITEM, Item(2, VIDEO | 0x4011)),
    ("forward", ITEM, Item(2, VIDEO | 0x402c)),
];

/// Marks of a device's own items: which device's they are, above the
/// number's 16 bits. `parse`'s caller takes them off.
pub(crate) const WAVE: u32 = 0x1_0000;
pub(crate) const SEQ: u32 = 0x2_0000;
pub(crate) const CD: u32 = 0x3_0000;
pub(crate) const VIDEO: u32 = 0x4_0000;

pub(crate) const VERBS: &[Verb] = &[
    v(
        "open",
        OPEN,
        &[
            ("shareable", 0x100, None),
            ("type", 0x2000, Str(2)),
            ("alias", 0x400, Str(4)),
            ("buffer", 0x1_0000, Int(5)),
            ("style", 0x1_0000, ConstInt(5, STYLES)),
            ("parent", 0x2_0000, Int(6)),
            ("nostatic", 0x4_0000, None),
        ],
    ),
    v("close", CLOSE, &[]),
    v(
        "play",
        PLAY,
        &[
            ("from", 4, Int(1)),
            ("to", 8, Int(2)),
            ("repeat", 0x1_0000, None),
            ("reverse", 0x2_0000, None),
            ("window", 0x0100_0000, None),
            ("fullscreen", 0x0200_0000, None),
        ],
    ),
    v("seek", SEEK, &[("to start", 0x100, None), ("to end", 0x200, None), ("to", 8, Int(1))]),
    v("stop", STOP, &[("hold", 0x1_0000, None)]),
    v("pause", PAUSE, &[]),
    v("resume", RESUME, &[]),
    v(
        "info",
        INFO,
        &[
            ("product", 0x100, None),
            ("file", 0x200, None),
            ("upc", 0x400, None),
            ("identity", 0x800, None),
            ("name", 0x1000, None),
            ("copyright", 0x2000, None),
            ("window text", 0x1_0000, None),
            ("text", 0x1_0000, None),
            ("version", 0x4_0000, None),
            ("input", 0x40_0000, None),
            ("output", 0x80_0000, None),
        ],
    ),
    v(
        "capability",
        GETDEVCAPS,
        &[
            ("can record", ITEM, Item(2, 1)),
            ("has audio", ITEM, Item(2, 2)),
            ("has video", ITEM, Item(2, 3)),
            ("device type", ITEM, Item(2, 4)),
            ("uses files", ITEM, Item(2, 5)),
            ("compound device", ITEM, Item(2, 6)),
            ("can eject", ITEM, Item(2, 7)),
            ("can play", ITEM, Item(2, 8)),
            ("can save", ITEM, Item(2, 9)),
            ("inputs", ITEM, Item(2, WAVE | 0x4001)),
            ("outputs", ITEM, Item(2, WAVE | 0x4002)),
            ("can stretch", ITEM, Item(2, VIDEO | 0x4001)),
            ("can freeze", ITEM, Item(2, VIDEO | 0x4002)),
            ("windows", ITEM, Item(2, VIDEO | 0x4003)),
            ("can reverse", ITEM, Item(2, VIDEO | 0x4004)),
            ("uses palettes", ITEM, Item(2, VIDEO | 0x4006)),
        ],
    ),
    v(
        "set",
        SET,
        &[
            ("door open", 0x100, None),
            ("door closed", 0x200, None),
            ("time format", 0x400, Const(1, TIME_FORMATS)),
            ("audio", 0x800, Const(2, &[("all", 0), ("left", 1), ("right", 2)])),
            ("video", 0x1000, None),
            ("on", 0x2000, None),
            ("off", 0x4000, None),
            ("any input", 0x0400_0000, None),
            ("any output", 0x0800_0000, None),
            ("input", 0x40_0000, Int(3)),
            ("output", 0x80_0000, Int(4)),
            ("formattag", 0x1_0000, ConstInt(5, &[("pcm", 1)])),
            ("format tag", 0x1_0000, ConstInt(5, &[("pcm", 1)])),
            ("channels", 0x2_0000, Int(6)),
            ("samplespersec", 0x4_0000, Int(7)),
            ("avgbytespersec", 0x8_0000, Int(8)),
            ("bytespersec", 0x8_0000, Int(8)),
            ("alignment", 0x10_0000, Int(9)),
            ("bitspersample", 0x20_0000, Int(10)),
            ("tempo", 0x1_0000, Int(3)),
            ("port", 0x2_0000, ConstInt(4, &[("mapper", 0xffff), ("none", 0xfffd)])),
            ("slave", 0x4_0000, Const(5, &[("file", 0x4002), ("midi", 0x4003), ("smpte", 0x4004), ("none", 0xfffd)])),
            ("master", 0x8_0000, Const(6, &[("midi", 0x4003), ("smpte", 0x4004), ("none", 0xfffd)])),
            ("offset", 0x0100_0000, Int(7)),
            ("seek exactly", 0x1_0000, None),
            ("speed", 0x2_0000, Int(3)),
        ],
    ),
    v("setaudio", SETAUDIO, &[
        ("left volume", 0x01a0_0000, ItemInt(1, 0x4002, 2)),
        ("right volume", 0x01c0_0000, ItemInt(1, 0x4002, 2)),
        ("volume", 0x0180_0000, ItemInt(1, 0x4002, 2)),
        ("left", 0x20_0000, None),
        ("right", 0x40_0000, None),
        ("on", 0x2000, None),
        ("off", 0x4000, None),
    ]),
    v("setvideo", SETVIDEO, &[("on", 0x2000, None), ("off", 0x4000, None)]),
    v("status", STATUS, STATUS_WORDS),
    v("record", RECORD, &[("from", 4, Int(1)), ("to", 8, Int(2)), ("insert", 0x100, None), ("overwrite", 0x200, None)]),
    // A file's name without a keyword.
    v("save", SAVE, &[("", 0x100, Str(1))]),
    v("load", LOAD, &[("", 0x100, Str(1))]),
    v("delete", DELETE, &[("from", 4, Int(1)), ("to", 8, Int(2))]),
    v("cue", CUE, &[("input", 0x40_0000, None), ("output", 0x80_0000, None), ("to", 8, Int(1))]),
    v(
        "put",
        PUT,
        &[
            ("source", 0x2_0000, None),
            ("destination", 0x4_0000, None),
            ("window client", 0x60_0000, None),
            ("window", 0x20_0000, None),
            ("at", 0x1_0000, Rect(1)),
        ],
    ),
    v(
        "where",
        WHERE,
        &[("source", 0x2_0000, None), ("destination", 0x4_0000, None), ("window", 0x20_0000, None), ("max", 0x40_0000, None)],
    ),
    v(
        "window",
        WINDOW,
        &[
            ("handle default", 0x1_0000, Item(1, 0)),
            ("handle", 0x1_0000, Int(1)),
            ("state", 0x4_0000, Const(2, STATES)),
            ("text", 0x8_0000, Str(3)),
            ("fixed", 0x20_0000, None),
            ("stretch", 0x10_0000, None),
        ],
    ),
    v("step", STEP, &[("by", 0x2_0000, Int(1)), ("reverse", 0x1_0000, None)]),
    v("realize", REALIZE, &[("normal", 0x1_0000, None), ("background", 0x2_0000, None)]),
    v("update", UPDATE, &[("hdc", 0x2_0000, Int(5)), ("at", 0x1_0000, Rect(1)), ("paint", 0x4_0000, None)]),
    v("freeze", FREEZE, &[]),
    v("unfreeze", UNFREEZE, &[]),
    v("configure", CONFIGURE, &[]),
    v("spin", SPIN, &[("up", 0x1_0000, None), ("down", 0x2_0000, None)]),
    v("break", BREAK, &[("on", 0x100, Int(1)), ("off", 0x400, None)]),
    v("sysinfo", SYSINFO, &[("installname", 0x800, None), ("quantity", 0x100, None), ("open", 0x200, None), ("name", 0x400, Int(3))]),
];
