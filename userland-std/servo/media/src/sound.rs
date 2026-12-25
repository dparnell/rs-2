//! Sound output: the kernel's mixer (kernel/src/api/audio.rs), and WebAudio's
//! sink and decoder on it.

use std::collections::VecDeque;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use mse::Kind;
use servo_media_audio::block::Chunk;
use servo_media_audio::decoder::{AudioDecoder, AudioDecoderCallbacks, AudioDecoderError, AudioDecoderOptions};
use servo_media_audio::render_thread::{AudioRenderThreadMsg, SinkEosCallback};
use servo_media_audio::sink::{AudioSink, AudioSinkError};
use servo_media_streams::MediaSocket;

use crate::dll;

unsafe extern "C" {
    #[link_name = "RS2API.301"]
    fn Rs2AudioOpen(rate: u32, channels: u32, bits: u32, h: *mut u32) -> u32;
    #[link_name = "RS2API.302"]
    fn Rs2AudioWrite(h: u32, data: *const i16, cb: u32) -> u32;
    #[link_name = "RS2API.303"]
    fn Rs2AudioQueryPos(h: u32, bytes: *mut u32) -> u32;
    #[link_name = "RS2API.305"]
    fn Rs2AudioStop(h: u32) -> u32;
    #[link_name = "RS2API.306"]
    fn Rs2AudioClose(h: u32) -> u32;
    #[link_name = "RS2API.307"]
    fn Rs2AudioSetVolume(h: u32, volume: u32) -> u32;
    #[link_name = "RS2API.308"]
    fn Rs2AudioPause(h: u32, pause: u32) -> u32;
}

/// The kernel's stream, or without sound hardware a clock that runs as if
/// there were one.
enum Device {
    Stream { h: u32, seen: u32 },
    Clock { since: Option<Instant>, before: u64 },
}

/// 16-bit stereo.
pub struct Output {
    rate: u32,
    device: Device,
    paused: bool,
    volume: u32,
    written: u64,
    /// Frames played, and the count of the ones that Stop threw away.
    played: u64,
    lost: u64,
}

impl Output {
    pub fn open(rate: u32, silent: bool) -> Output {
        let mut h = 0;
        let ok = !silent && unsafe { Rs2AudioOpen(rate, 2, 16, &mut h) } == 0;
        let device = if ok { Device::Stream { h, seen: 0 } } else { Device::Clock { since: Some(Instant::now()), before: 0 } };
        Output { rate, device, paused: false, volume: 100, written: 0, played: 0, lost: 0 }
    }

    /// Frames played since it was opened, thrown away ones included.
    pub fn played(&mut self) -> u64 {
        match &mut self.device {
            Device::Stream { h, seen } => {
                let mut now = *seen;
                unsafe { Rs2AudioQueryPos(*h, &mut now) };
                self.played += (now.wrapping_sub(*seen) / 4) as u64;
                // (Whole frames only: the rest counts the next time.)
                *seen = now - now.wrapping_sub(*seen) % 4;
            }
            Device::Clock { since, before } => {
                let run = since.map_or(0, |s| (s.elapsed().as_micros() * self.rate as u128 / 1_000_000) as u64);
                // It stands when there is nothing left.
                self.played = (*before + run).min(self.written - self.lost);
                if since.is_some() && self.played < *before + run {
                    *before = self.played;
                    *since = Some(Instant::now());
                }
            }
        }
        self.played + self.lost
    }

    pub fn written(&self) -> u64 {
        self.written
    }

    pub fn queued(&mut self) -> u64 {
        self.written.saturating_sub(self.played())
    }

    pub fn write(&mut self, samples: &[i16]) {
        if let Device::Stream { h, .. } = self.device {
            unsafe { Rs2AudioWrite(h, samples.as_ptr(), size_of_val(samples) as u32) };
        }
        self.written += samples.len() as u64 / 2;
    }

    pub fn pause(&mut self, pause: bool) {
        if pause == self.paused {
            return;
        }
        self.played();
        self.paused = pause;
        match &mut self.device {
            Device::Stream { h, .. } => unsafe {
                Rs2AudioPause(*h, pause as u32);
            },
            Device::Clock { since, before } => {
                *before = self.played;
                *since = (!pause).then(Instant::now);
            }
        }
    }

    pub fn volume(&mut self, volume: u32) {
        if volume != self.volume {
            self.volume = volume;
            if let Device::Stream { h, .. } = self.device {
                unsafe { Rs2AudioSetVolume(h, volume.min(100)) };
            }
        }
    }

    /// Throws away what has not been heard.
    pub fn discard(&mut self) {
        if let Device::Stream { h, .. } = self.device {
            unsafe { Rs2AudioStop(h) };
        }
        let left = self.queued();
        self.lost += left;
        if let Device::Clock { since, before } = &mut self.device {
            *before = self.played;
            *since = since.map(|_| Instant::now());
        }
    }
}

impl Drop for Output {
    fn drop(&mut self) {
        if let Device::Stream { h, .. } = self.device {
            unsafe {
                Rs2AudioStop(h);
                Rs2AudioClose(h);
            }
        }
    }
}

pub fn to_i16(samples: impl IntoIterator<Item = f32>) -> impl Iterator<Item = i16> {
    samples.into_iter().map(|s| (s.clamp(-1.0, 1.0) * 32767.0) as i16)
}

/// Milliseconds of WebAudio's sound that were written and not heard yet. The
/// kernel mixes 100 ms ahead of the hardware (LEAD_MS in kernel/src/audio.rs),
/// and they count: with less than that here the mixer runs dry each time, and
/// WebAudio's clock, which is what was rendered, is slow. The rest is for
/// this thread being late.
const AHEAD_MS: u32 = 150;
/// Milliseconds rendered that wait here.
const READY_MS: u32 = 30;

struct Queue {
    samples: VecDeque<i16>,
    playing: bool,
    closed: bool,
    enough: usize,
}

/// WebAudio's output.
pub struct Sink(Arc<(Mutex<Queue>, Condvar)>);

impl Sink {
    pub fn new() -> Sink {
        let q = Queue { samples: VecDeque::new(), playing: false, closed: false, enough: 0 };
        Sink(Arc::new((Mutex::new(q), Condvar::new())))
    }
}

impl Drop for Sink {
    fn drop(&mut self) {
        self.0.0.lock().unwrap().closed = true;
        self.0.1.notify_all();
    }
}

impl AudioSink for Sink {
    fn init(&self, rate: f32, graph: Sender<AudioRenderThreadMsg>) -> Result<(), AudioSinkError> {
        let rate = (rate as u32).clamp(4000, 96000);
        self.0.0.lock().unwrap().enough = (rate * READY_MS / 1000 * 2) as usize;
        let shared = self.0.clone();
        let run = move || {
            let mut out: Option<Output> = None;
            loop {
                let (queue, changed) = &*shared;
                let mut q = queue.lock().unwrap();
                if q.closed {
                    return;
                }
                if !q.playing {
                    if let Some(o) = &mut out {
                        o.pause(true);
                    }
                    drop(changed.wait(q).unwrap());
                    continue;
                }
                let o = out.get_or_insert_with(|| Output::open(rate, false));
                o.pause(false);
                let room = o.queued() < (rate * AHEAD_MS / 1000) as u64;
                if !room || q.samples.is_empty() {
                    drop(changed.wait_timeout(q, Duration::from_millis(5)).unwrap());
                    continue;
                }
                let n = q.samples.len().min(rate as usize / 100 * 2);
                let piece: Vec<_> = q.samples.drain(..n).collect();
                drop(q);
                o.write(&piece);
                if graph.send(AudioRenderThreadMsg::SinkNeedData).is_err() {
                    return;
                }
            }
        };
        std::thread::Builder::new().name("WebAudio".into()).spawn(run).map_err(|e| AudioSinkError::Backend(e.to_string()))?;
        Ok(())
    }

    fn init_stream(&self, _: u8, _: f32, _: Box<dyn MediaSocket>) -> Result<(), AudioSinkError> {
        Ok(())
    }

    fn play(&self) -> Result<(), AudioSinkError> {
        self.0.0.lock().unwrap().playing = true;
        self.0.1.notify_all();
        Ok(())
    }

    fn stop(&self) -> Result<(), AudioSinkError> {
        self.0.0.lock().unwrap().playing = false;
        self.0.1.notify_all();
        Ok(())
    }

    fn has_enough_data(&self) -> bool {
        let q = self.0.0.lock().unwrap();
        q.samples.len() >= q.enough
    }

    fn push_data(&self, mut chunk: Chunk) -> Result<(), AudioSinkError> {
        let mut q = self.0.0.lock().unwrap();
        let Some(block) = chunk.blocks.get_mut(0) else {
            q.samples.extend([0; 256]);
            return Ok(());
        };
        let channels = block.chan_count() as usize;
        let all = block.interleave();
        match channels {
            0 => q.samples.extend([0; 256]),
            1 => q.samples.extend(to_i16(all.into_iter().flat_map(|s| [s, s]))),
            n => q.samples.extend(to_i16(all.chunks_exact(n).flat_map(|f| [f[0], f[1]]))),
        }
        self.0.1.notify_all();
        Ok(())
    }

    fn set_eos_callback(&self, _: SinkEosCallback) {}
}

struct Memory(Vec<u8>);

impl dll::Bytes for Memory {
    fn read(&self, at: u64, to: &mut [u8]) -> Option<usize> {
        let rest = self.0.get(at as usize..).unwrap_or(&[]);
        let n = rest.len().min(to.len());
        to[..n].copy_from_slice(&rest[..n]);
        Some(n)
    }

    fn size(&self) -> Option<u64> {
        Some(self.0.len() as u64)
    }
}

/// decodeAudioData.
pub struct FileDecoder;

impl AudioDecoder for FileDecoder {
    fn decode(&self, data: Vec<u8>, callbacks: AudioDecoderCallbacks, options: Option<AudioDecoderOptions>) {
        let rate = options.unwrap_or_default().sample_rate as u32;
        let run = move || match decode_all(data, rate) {
            Ok((channels, samples)) => {
                callbacks.ready(channels as u32);
                for c in 0..channels {
                    let one: Vec<f32> = samples.iter().skip(c).step_by(channels).copied().collect();
                    // (A bit per channel.)
                    callbacks.progress(Box::new(one), 1 << c);
                }
                callbacks.eos();
            }
            Err(e) => {
                log::warn!("decodeAudioData: {e}");
                callbacks.error(AudioDecoderError::InvalidMediaFormat);
            }
        };
        let _ = std::thread::Builder::new().name("decodeAudioData".into()).spawn(run);
    }
}

fn decode_all(data: Vec<u8>, rate: u32) -> Result<(usize, Vec<f32>), String> {
    let mut file = dll::File::open(Arc::new(Memory(data)))?;
    let desc = file.desc(Kind::Audio).ok_or("no sound in it")?;
    let channels = desc.channels.clamp(1, 2) as usize;
    let mut decoder = dll::Decoder::open(desc)?;
    decoder.sound(rate, channels as u32);
    let mut all = Vec::new();
    loop {
        let packet = match file.read() {
            dll::Read::Frame(Kind::Audio, f) => Some(f),
            dll::Read::Frame(..) => continue,
            dll::Read::End => None,
            dll::Read::Failed(e) if all.is_empty() => return Err(e),
            dll::Read::Failed(_) => None,
        };
        loop {
            let sent = decoder.send(packet.as_ref());
            while let Some(f) = decoder.receive() {
                all.extend(decoder.pcm(&f, channels));
            }
            if sent != dll::Sent::Full {
                break;
            }
        }
        if packet.is_none() {
            break;
        }
    }
    if all.is_empty() { Err("nothing in it could be decoded".into()) } else { Ok((channels, all)) }
}
