//! The data side of Media Source Extensions
//! (<https://www.w3.org/TR/media-source-2/>): parsers for the segments that
//! pages append (fragmented MP4, WebM), the track buffers they fill, and
//! what a player reads from them. The DOM side is in patches/servo-script,
//! the player in ../media. Times are microseconds.

pub mod mp4;
pub mod source;
pub mod types;
pub mod webm;

use std::cell::RefCell;
use std::sync::Arc;

pub use source::{AppendError, Cursor, Next, Source};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Video,
    Audio,
}

/// What a decoder has to know about a track.
#[derive(Clone, Debug, PartialEq)]
pub struct Desc {
    pub kind: Kind,
    /// FFmpeg's name of the decoder.
    pub codec: &'static str,
    pub width: u32,
    pub height: u32,
    pub rate: u32,
    pub channels: u32,
    /// The codec's set-up data as FFmpeg wants it.
    pub extra: Vec<u8>,
}

/// A coded frame: what goes into a decoder at once.
#[derive(Clone, Debug)]
pub struct Frame {
    pub pts: i64,
    pub dts: i64,
    pub duration: i64,
    pub key: bool,
    pub data: Arc<[u8]>,
    pub desc: Arc<Desc>,
    /// The key frame it hangs on (a number of `source`'s).
    pub gop: u64,
}

impl Frame {
    pub fn end(&self) -> i64 {
        self.pts + self.duration
    }
}

/// What a parser finds.
pub enum Item {
    /// An initialization segment: the duration, if known, and the tracks.
    Init(Option<i64>, Vec<(u64, Arc<Desc>)>),
    Frame(u64, Frame),
}

/// A parser of appended bytes, in whatever pieces they come.
pub trait Parser: Send {
    fn push(&mut self, data: &[u8], out: &mut Vec<Item>) -> Result<(), String>;
    /// No more data: what was held back.
    fn finish(&mut self, out: &mut Vec<Item>);
    /// Forget a half segment, but not the tracks.
    fn reset(&mut self);
}

thread_local! {
    static NEXT: RefCell<Option<Arc<Source>>> = const { RefCell::new(None) };
}

/// Runs `create`, in which the player that is created takes `source`.
/// (Servo's interface for making players has no place for it.)
pub fn with_source<R>(source: Arc<Source>, create: impl FnOnce() -> R) -> R {
    NEXT.with(|n| *n.borrow_mut() = Some(source));
    let r = create();
    NEXT.with(|n| n.borrow_mut().take());
    r
}

/// The source for the player being created on this thread, if it has one.
pub fn take_source() -> Option<Arc<Source>> {
    NEXT.with(|n| n.borrow_mut().take())
}

/// The next `N` bytes as a big-endian number, by `at`.
pub(crate) fn be(data: &[u8], at: usize, n: usize) -> Option<u64> {
    Some(data.get(at..at.checked_add(n)?)?.iter().fold(0, |a, b| a << 8 | *b as u64))
}

/// `t` of `scale` per second in microseconds.
pub(crate) fn us(t: i64, scale: u64) -> i64 {
    (t as i128 * 1_000_000).div_euclid(scale.max(1) as i128) as i64
}
