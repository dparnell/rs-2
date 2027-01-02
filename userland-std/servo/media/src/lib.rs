//! Servo's media backend on rs2: FFmpeg's decoders in MEDIA64.DLL
//! (docs/MEDIA64.md), the kernel's mixer, pictures into WebRender. Without
//! the DLL nothing can be played, as with the backend of Servo's whose place
//! this crate takes (its name, and that of its type). Cameras' pictures come
//! from the crate `capture`, which the page's side asks for them itself.

mod dll;
mod dummy;
mod file;
mod player;
mod sound;

use std::sync::{Arc, Mutex, mpsc};

use dummy::*;
use mse::types::{self, Support};
use servo_base::generic_channel::GenericCallback;
use servo_media::{Backend, BackendInit, SupportsMediaType};
use servo_media_audio::context::{AudioContext, AudioContextOptions};
use servo_media_audio::decoder::AudioDecoder;
use servo_media_audio::sink::AudioSinkError;
use servo_media_audio::{AudioBackend, AudioStreamReader};
use servo_media_player::audio::AudioRenderer;
use servo_media_player::context::PlayerGLContext;
use servo_media_player::video::VideoFrameRenderer;
use servo_media_player::{Player, PlayerEvent, StreamType};
use servo_media_streams::capture::MediaTrackConstraintSet;
use servo_media_streams::device_monitor::MediaDeviceMonitor;
use servo_media_streams::registry::{MediaStreamId, register_stream};
use servo_media_streams::{MediaOutput, MediaSocket, MediaStreamType};
use servo_media_traits::{BackendMsg, ClientContextId};
use servo_media_webrtc::{WebRtcController, WebRtcSignaller};

pub struct DummyBackend {
    /// Where audio contexts say that they are gone, which waits for an
    /// answer.
    gone: Arc<Mutex<mpsc::Sender<BackendMsg>>>,
}

impl BackendInit for DummyBackend {
    fn init() -> Box<dyn Backend> {
        let (gone, all) = mpsc::channel();
        let answer = move || {
            for m in all {
                let BackendMsg::Shutdown { tx_ack, .. } = m;
                let _ = tx_ack.send(());
            }
        };
        let _ = std::thread::Builder::new().name("media backend".into()).spawn(answer);
        Box::new(DummyBackend { gone: Arc::new(Mutex::new(gone)) })
    }
}

fn stream() -> MediaStreamId {
    register_stream(Arc::new(Mutex::new(DummyMediaStream { id: MediaStreamId::new() })))
}

impl Backend for DummyBackend {
    fn create_player(
        &self,
        id: &ClientContextId,
        kind: StreamType,
        element: GenericCallback<PlayerEvent>,
        picture: Option<Arc<Mutex<dyn VideoFrameRenderer>>>,
        graph: Option<Arc<Mutex<dyn AudioRenderer>>>,
        _: Box<dyn PlayerGLContext>,
    ) -> Arc<Mutex<dyn Player>> {
        Arc::new(Mutex::new(player::Player::new(id, kind == StreamType::Stream, element, picture, graph)))
    }

    fn create_audio_context(&self, id: &ClientContextId, options: AudioContextOptions) -> Result<Arc<Mutex<AudioContext>>, AudioSinkError> {
        Ok(Arc::new(Mutex::new(AudioContext::new::<Self>(0, id, self.gone.clone(), options)?)))
    }

    fn can_play_type(&self, media_type: &str) -> SupportsMediaType {
        match types::file(media_type) {
            _ if !dll::present() => SupportsMediaType::No,
            Support::No => SupportsMediaType::No,
            Support::Maybe => SupportsMediaType::Maybe,
            Support::Probably => SupportsMediaType::Probably,
        }
    }

    fn mute(&self, id: &ClientContextId, silent: bool) {
        player::silence(id, silent);
    }

    fn suspend(&self, id: &ClientContextId) {
        player::suspend(id, true);
    }

    fn resume(&self, id: &ClientContextId) {
        player::suspend(id, false);
    }

    fn create_audiostream(&self) -> MediaStreamId {
        stream()
    }

    fn create_videostream(&self) -> MediaStreamId {
        stream()
    }

    fn create_stream_output(&self) -> Box<dyn MediaOutput> {
        Box::new(DummyMediaOutput)
    }

    fn create_audioinput_stream(&self, _: MediaTrackConstraintSet) -> Option<MediaStreamId> {
        None
    }

    fn create_videoinput_stream(&self, _: MediaTrackConstraintSet) -> Option<MediaStreamId> {
        None
    }

    fn create_stream_and_socket(&self, _: MediaStreamType) -> (Box<dyn MediaSocket>, MediaStreamId) {
        (Box::new(DummySocket), stream())
    }

    fn create_webrtc(&self, signaller: Box<dyn WebRtcSignaller>) -> WebRtcController {
        WebRtcController::new::<Self>(signaller)
    }

    fn get_device_monitor(&self) -> Box<dyn MediaDeviceMonitor> {
        Box::new(DummyMediaDeviceMonitor {})
    }
}

impl AudioBackend for DummyBackend {
    type Sink = sound::Sink;

    fn make_decoder() -> Box<dyn AudioDecoder> {
        Box::new(sound::FileDecoder)
    }

    fn make_sink() -> Result<Self::Sink, AudioSinkError> {
        Ok(sound::Sink::new())
    }

    fn make_streamreader(_: MediaStreamId, _: f32) -> Result<Box<dyn AudioStreamReader + Send>, AudioSinkError> {
        Ok(Box::new(DummyStreamReader))
    }
}
