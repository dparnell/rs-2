//! Windows' MCI command strings ("open c:\x.wav type waveaudio alias a").
//!
//! [`parse`] turns a string into what mciSendCommand takes: a message,
//! its flags and a parameter block (as double words: Windows lays the
//! blocks out alike for 16- and 32-bit programs), with the strings the
//! block points at beside it. [`reply_text`] gives the text mciSendString
//! returns for a block's answer, [`error_text`] mciGetErrorString's.
//!
//! OS/2's MCI has strings of its own (crates/mci), much the same to read
//! but with other messages, flags, items and defaults.

#![cfg_attr(not(test), no_std)]

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;

mod table;
mod text;

pub use text::{error_text, mode_name, reply_text, time_format_name, type_name};

pub const OPEN: u32 = 0x803;
pub const CLOSE: u32 = 0x804;
pub const PLAY: u32 = 0x806;
pub const SEEK: u32 = 0x807;
pub const STOP: u32 = 0x808;
pub const PAUSE: u32 = 0x809;
pub const INFO: u32 = 0x80a;
pub const GETDEVCAPS: u32 = 0x80b;
pub const SPIN: u32 = 0x80c;
pub const SET: u32 = 0x80d;
pub const STEP: u32 = 0x80e;
pub const RECORD: u32 = 0x80f;
pub const SYSINFO: u32 = 0x810;
pub const BREAK: u32 = 0x811;
pub const SAVE: u32 = 0x813;
pub const STATUS: u32 = 0x814;
pub const CUE: u32 = 0x830;
pub const REALIZE: u32 = 0x840;
pub const WINDOW: u32 = 0x841;
pub const PUT: u32 = 0x842;
pub const WHERE: u32 = 0x843;
pub const FREEZE: u32 = 0x844;
pub const UNFREEZE: u32 = 0x845;
pub const LOAD: u32 = 0x850;
pub const UPDATE: u32 = 0x854;
pub const RESUME: u32 = 0x855;
pub const DELETE: u32 = 0x856;
pub const CONFIGURE: u32 = 0x87a;
pub const SETAUDIO: u32 = 0x873;
pub const SETVIDEO: u32 = 0x876;

pub const NOTIFY: u32 = 1;
pub const WAIT: u32 = 2;

pub const FORMAT_MS: u32 = 0;
pub const FORMAT_HMS: u32 = 1;
pub const FORMAT_MSF: u32 = 2;
pub const FORMAT_FRAMES: u32 = 3;
pub const FORMAT_SMPTE_24: u32 = 4;
pub const FORMAT_SMPTE_30DROP: u32 = 7;
pub const FORMAT_BYTES: u32 = 8;
pub const FORMAT_SAMPLES: u32 = 9;
pub const FORMAT_TMSF: u32 = 10;
pub const FORMAT_SONGPTR: u32 = 0x4001;

/// Error codes (MCIERR_BASE 256).
pub mod err {
    pub const INVALID_DEVICE_ID: u32 = 257;
    pub const UNRECOGNIZED_KEYWORD: u32 = 259;
    pub const UNRECOGNIZED_COMMAND: u32 = 261;
    pub const HARDWARE: u32 = 262;
    pub const INVALID_DEVICE_NAME: u32 = 263;
    pub const OUT_OF_MEMORY: u32 = 264;
    pub const DEVICE_OPEN: u32 = 265;
    pub const CANNOT_LOAD_DRIVER: u32 = 266;
    pub const MISSING_COMMAND_STRING: u32 = 267;
    pub const PARAM_OVERFLOW: u32 = 268;
    pub const MISSING_STRING_ARGUMENT: u32 = 269;
    pub const BAD_INTEGER: u32 = 270;
    pub const DRIVER_INTERNAL: u32 = 272;
    pub const MISSING_PARAMETER: u32 = 273;
    pub const UNSUPPORTED_FUNCTION: u32 = 274;
    pub const FILE_NOT_FOUND: u32 = 275;
    pub const DEVICE_NOT_READY: u32 = 276;
    pub const DRIVER: u32 = 278;
    pub const CANNOT_USE_ALL: u32 = 279;
    pub const EXTENSION_NOT_FOUND: u32 = 281;
    pub const OUTOFRANGE: u32 = 282;
    pub const FLAGS_NOT_COMPATIBLE: u32 = 284;
    pub const FILE_NOT_SAVED: u32 = 286;
    pub const DEVICE_TYPE_REQUIRED: u32 = 287;
    pub const DUPLICATE_ALIAS: u32 = 289;
    pub const BAD_CONSTANT: u32 = 290;
    pub const MUST_USE_SHAREABLE: u32 = 291;
    pub const MISSING_DEVICE_NAME: u32 = 292;
    pub const BAD_TIME_FORMAT: u32 = 293;
    pub const NO_CLOSING_QUOTE: u32 = 294;
    pub const DUPLICATE_FLAGS: u32 = 295;
    pub const INVALID_FILE: u32 = 296;
    pub const NULL_PARAMETER_BLOCK: u32 = 297;
    pub const NEW_REQUIRES_ALIAS: u32 = 299;
    pub const NONAPPLICABLE_FUNCTION: u32 = 302;
    pub const ILLEGAL_FOR_AUTO_OPEN: u32 = 303;
    pub const FILENAME_REQUIRED: u32 = 304;
    pub const EXTRA_CHARACTERS: u32 = 305;
    pub const DEVICE_NOT_INSTALLED: u32 = 306;
    pub const NO_INTEGER: u32 = 312;
    pub const WAVE_OUTPUTSINUSE: u32 = 320;
    pub const WAVE_OUTPUTSUNSUITABLE: u32 = 326;
    pub const WAVE_INPUTSUNSUITABLE: u32 = 328;
    pub const NO_WINDOW: u32 = 346;
}

/// What a keyword is followed by, and where it goes in the block (the
/// double word's number).
#[derive(Clone, Copy)]
pub(crate) enum Arg {
    None,
    /// A whole number, or a time ("mm:ss:ff").
    Int(usize),
    Str(usize),
    /// Nothing: the keyword is a value of its own.
    Item(usize, u32),
    /// One of these names.
    Const(usize, &'static [(&'static str, u32)]),
    /// One of these names, or a number.
    ConstInt(usize, &'static [(&'static str, u32)]),
    /// Four numbers.
    Rect(usize),
    /// "setaudio volume to 500": an item, then its value.
    ItemInt(usize, u32, usize),
}

/// A command as mciSendCommand takes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Command {
    pub msg: u32,
    pub flags: u32,
    /// The device's name, alias or file ("" for a command without one).
    pub device: String,
    /// The parameter block; `[0]` is the callback window's.
    pub block: [u32; 16],
    /// Strings to point the block's double words at.
    pub strings: Vec<(usize, String)>,
}

impl Command {
    pub fn string(&self, slot: usize) -> Option<&str> {
        self.strings.iter().find(|(s, _)| *s == slot).map(|(_, t)| t.as_str())
    }
}

struct Scan<'a> {
    s: &'a str,
}

impl<'a> Scan<'a> {
    fn skip(&mut self) {
        self.s = self.s.trim_start_matches([' ', '\t', '\r', '\n']);
    }

    fn done(&mut self) -> bool {
        self.skip();
        self.s.is_empty()
    }

    /// The next word, or quoted text.
    fn word(&mut self) -> Result<Option<String>, u32> {
        if self.done() {
            return Ok(None);
        }
        if let Some(r) = self.s.strip_prefix('"') {
            let end = r.find('"').ok_or(err::NO_CLOSING_QUOTE)?;
            let w = String::from(&r[..end]);
            self.s = &r[end + 1..];
            return Ok(Some(w));
        }
        let end = self.s.find([' ', '\t', '\r', '\n']).unwrap_or(self.s.len());
        let w = String::from(&self.s[..end]);
        self.s = &self.s[end..];
        Ok(Some(w))
    }

    /// Take keyword `k` (of one or more words, any spaces between them),
    /// if it is next.
    fn take(&mut self, k: &str) -> bool {
        let keep = self.s;
        if k.is_empty() {
            return true;
        }
        for w in k.split(' ') {
            self.skip();
            let ok = self.s.get(..w.len()).is_some_and(|p| p.eq_ignore_ascii_case(w)) && self.s[w.len()..].chars().next().is_none_or(|c| c.is_whitespace());
            if !ok {
                self.s = keep;
                return false;
            }
            self.s = &self.s[w.len()..];
        }
        true
    }
}

/// A number: decimal, or parts with colons packed from the low byte up
/// ("2:30:00": MSF, TMSF, HMS).
pub fn number(w: &str) -> Option<u32> {
    if w.contains(':') {
        let mut v = 0u32;
        for (i, p) in w.split(':').enumerate() {
            let n: u32 = p.parse().ok()?;
            if i > 3 || n > 255 {
                return None;
            }
            v |= n << (8 * i);
        }
        return Some(v);
    }
    match w.strip_prefix('-') {
        Some(r) => r.parse::<u32>().ok().map(|n| n.wrapping_neg()),
        None => w.parse().ok(),
    }
}

/// The verb of a command string and what follows it. STATUS and
/// GETDEVCAPS items of one kind of device's own carry a mark above their
/// low 16 bits (the numbers mean something else to another kind):
/// [`reply_text`] wants it, the device does not.
pub fn parse(s: &str) -> Result<Command, u32> {
    let mut sc = Scan { s };
    let Some(verb) = sc.word()? else { return Err(err::MISSING_COMMAND_STRING) };
    let v = table::VERBS.iter().find(|v| v.name.eq_ignore_ascii_case(&verb)).ok_or(err::UNRECOGNIZED_COMMAND)?;
    let mut c = Command { msg: v.msg, flags: 0, device: String::new(), block: [0; 16], strings: Vec::new() };
    if v.device {
        c.device = sc.word()?.filter(|d| !d.is_empty()).ok_or(err::MISSING_DEVICE_NAME)?;
    }
    while !sc.done() {
        let Some(k) = table::COMMON.iter().chain(v.words).find(|k| sc.take(k.0)) else {
            return Err(if c.flags == 0 && v.words.is_empty() { err::EXTRA_CHARACTERS } else { err::UNRECOGNIZED_KEYWORD });
        };
        let &(name, flag, arg) = k;
        // An item's flag is every item's; two of anything else is one too
        // many.
        let item = matches!(arg, Arg::Item(..) | Arg::ItemInt(..));
        if flag != 0 && c.flags & flag == flag && !item {
            return Err(err::DUPLICATE_FLAGS);
        }
        c.flags |= flag;
        let int = |sc: &mut Scan| -> Result<u32, u32> {
            let w = sc.word()?.ok_or(err::NO_INTEGER)?;
            number(&w).ok_or(err::BAD_INTEGER)
        };
        match arg {
            Arg::None => {}
            Arg::Int(i) => c.block[i] = int(&mut sc)?,
            Arg::Str(i) => {
                let w = sc.word()?.ok_or(err::MISSING_STRING_ARGUMENT)?;
                c.strings.push((i, w));
            }
            Arg::Item(i, n) => c.block[i] = n,
            Arg::ItemInt(i, n, at) => {
                c.block[i] = n;
                sc.take("to");
                c.block[at] = int(&mut sc)?;
            }
            Arg::Const(i, l) => match l.iter().find(|x| sc.take(x.0)) {
                Some(x) => c.block[i] = x.1,
                None => return Err(if name.starts_with("time") { err::BAD_TIME_FORMAT } else { err::BAD_CONSTANT }),
            },
            Arg::ConstInt(i, l) => match l.iter().find(|x| sc.take(x.0)) {
                Some(x) => c.block[i] = x.1,
                None => c.block[i] = int(&mut sc)?,
            },
            Arg::Rect(i) => {
                for n in 0..4 {
                    c.block[i + n] = int(&mut sc)?;
                }
            }
        }
    }
    Ok(c)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open() {
        let c = parse("open \"c:\\my file.wav\" type waveaudio alias x wait").unwrap();
        assert_eq!((c.msg, c.flags), (OPEN, 0x2000 | 0x400 | WAIT));
        assert_eq!(c.device, "c:\\my file.wav");
        assert_eq!(c.string(2), Some("waveaudio"));
        assert_eq!(c.string(4), Some("x"));
        let c = parse("OPEN x.avi parent 1234 style child").unwrap();
        assert_eq!(c.flags, 0x3_0000);
        assert_eq!((c.block[5], c.block[6]), (0x4000_0000, 1234));
        assert_eq!(parse("open"), Err(err::MISSING_DEVICE_NAME));
        assert_eq!(parse("open \"x"), Err(err::NO_CLOSING_QUOTE));
        assert_eq!(parse("open x alias"), Err(err::MISSING_STRING_ARGUMENT));
        assert_eq!(parse("open x alias a alias b"), Err(err::DUPLICATE_FLAGS));
    }

    #[test]
    fn play_and_seek() {
        let c = parse("play x from 100 to 2:30:10 notify").unwrap();
        assert_eq!((c.msg, c.flags), (PLAY, 0xd));
        assert_eq!((c.block[1], c.block[2]), (100, 2 | 30 << 8 | 10 << 16));
        assert_eq!(parse("seek x to start").unwrap().flags, 0x100);
        assert_eq!(parse("seek x to end wait").unwrap().flags, 0x202);
        let c = parse("seek x to 500").unwrap();
        assert_eq!((c.flags, c.block[1]), (8, 500));
        assert_eq!(parse("play x from"), Err(err::NO_INTEGER));
        assert_eq!(parse("play x from abc"), Err(err::BAD_INTEGER));
        assert_eq!(parse("play x sideways"), Err(err::UNRECOGNIZED_KEYWORD));
    }

    #[test]
    fn status_and_set() {
        let c = parse("status cd length track 3").unwrap();
        assert_eq!((c.msg, c.flags, c.block[2], c.block[3]), (STATUS, 0x110, 1, 3));
        assert_eq!(parse("status x number  of tracks").unwrap().block[2], 3);
        let c = parse("status x start position").unwrap();
        assert_eq!((c.flags, c.block[2]), (0x300, 2));
        let c = parse("set x time format milliseconds").unwrap();
        assert_eq!((c.msg, c.flags, c.block[1]), (SET, 0x400, 0));
        assert_eq!(parse("set x time format tmsf").unwrap().block[1], FORMAT_TMSF);
        assert_eq!(parse("set x time format weeks"), Err(err::BAD_TIME_FORMAT));
        let c = parse("set x audio left off").unwrap();
        assert_eq!((c.flags, c.block[2]), (0x4800, 1));
        assert_eq!(parse("set cd door open").unwrap().flags, 0x100);
        let c = parse("set w bitspersample 16 channels 2 samplespersec 44100").unwrap();
        assert_eq!((c.flags, c.block[10], c.block[6], c.block[7]), (0x26_0000, 16, 2, 44100));
        let c = parse("setaudio x volume to 500").unwrap();
        assert_eq!((c.msg, c.flags, c.block[1], c.block[2]), (SETAUDIO, 0x180_0000, 0x4002, 500));
    }

    #[test]
    fn others() {
        assert_eq!(parse(""), Err(err::MISSING_COMMAND_STRING));
        assert_eq!(parse("jump x"), Err(err::UNRECOGNIZED_COMMAND));
        let c = parse("put x destination at 0 0 160 120").unwrap();
        assert_eq!((c.flags, &c.block[1..5]), (0x5_0000, &[0, 0, 160, 120][..]));
        let c = parse("capability x can play").unwrap();
        assert_eq!((c.msg, c.block[2]), (GETDEVCAPS, 8));
        let c = parse("sysinfo all quantity open").unwrap();
        assert_eq!((c.msg, c.flags), (SYSINFO, 0x300));
        let c = parse("window x state hide").unwrap();
        assert_eq!((c.flags, c.block[2]), (0x4_0000, 0));
        assert_eq!(parse("window x handle 77").unwrap().block[1], 77);
        assert_eq!(parse("save x c:\\a.wav").unwrap().string(1), Some("c:\\a.wav"));
        assert_eq!(parse("close all").unwrap().device, "all");
    }

    #[test]
    fn replies() {
        assert_eq!(reply_text(STATUS, 4, 0x20d, 0), "stopped");
        assert_eq!(reply_text(STATUS, 1, 2 | 30 << 8 | 10 << 16, FORMAT_MSF), "02:30:10");
        assert_eq!(reply_text(STATUS, 2, 1 | 2 << 8 | 30 << 16 | 10 << 24, FORMAT_TMSF), "01:02:30:10");
        assert_eq!(reply_text(STATUS, 1, 1234, FORMAT_MS), "1234");
        assert_eq!(reply_text(STATUS, 5, 1, 0), "true");
        assert_eq!(reply_text(GETDEVCAPS, 4, 522, 0), "waveaudio");
        assert_eq!(error_text(263), Some("The specified device is not open or is not recognized by MCI."));
        assert_eq!(error_text(9999), None);
    }
}
