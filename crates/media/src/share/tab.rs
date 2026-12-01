//! The share of one Chrome tab (ADR 0737). The client asks the browser extension, over the
//! link of the native messaging host, to show the picker of Chrome (`choose`). The
//! extension sends the chosen tab over a WebRTC connection on the same computer: this module
//! answers its offer, exchanges the candidates, and gives the received pictures and sound to
//! the share as a capture of the system gives them. The share ends when the person stops it,
//! when the tab ends in Chrome, when the connection fails, and when the extension goes away.

use std::sync::{Arc, OnceLock};
use std::time::Duration;

use futures_util::StreamExt;
use junto_client_core::browser::link::{BrowserLink, LinkEvent};
use junto_client_core::browser::messages::{FromExtension, PictureLimit, Refusal, ToExtension};
use livekit::webrtc::audio_stream::native::NativeAudioStream;
use livekit::webrtc::ice_candidate::IceCandidate;
use livekit::webrtc::media_stream_track::MediaStreamTrack;
use livekit::webrtc::peer_connection::{AnswerOptions, PeerConnection, PeerConnectionState};
use livekit::webrtc::peer_connection_factory::{PeerConnectionFactory, RtcConfiguration};
use livekit::webrtc::session_description::{SdpType, SessionDescription};
use livekit::webrtc::video_frame::VideoBuffer;
use livekit::webrtc::video_stream::native::NativeVideoStream;
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::{broadcast, mpsc, oneshot};

use super::{
    CaptureError, CaptureRequest, CaptureSink, CaptureStream, Pending, PictureSource, Resolution,
    ScreenAccess, ScreenCapture, ShareSources, picture::PictureFrame,
};
use crate::audio::Format;

/// The time from the answer to the first picture of the tab.
pub const FIRST_PICTURE: Duration = Duration::from_secs(15);
const SOUND_RATE: i32 = 48_000;
const SOUND_CHANNELS: i32 = 2;

/// The capture of the system for screens, windows and applications, and the browser
/// extension for a tab.
pub struct WithTabs {
    system: Arc<dyn ScreenCapture>,
    link: Option<BrowserLink>,
}

impl WithTabs {
    pub fn new(system: Arc<dyn ScreenCapture>, link: Option<BrowserLink>) -> Self {
        Self { system, link }
    }
}

impl ScreenCapture for WithTabs {
    fn supported(&self) -> bool {
        self.system.supported()
    }

    fn access(&self) -> ScreenAccess {
        self.system.access()
    }

    fn request_access(&self) {
        self.system.request_access();
    }

    fn open_settings(&self) {
        self.system.open_settings();
    }

    fn sources(&self) -> Pending<Result<ShareSources, CaptureError>> {
        self.system.sources()
    }

    fn system_sound(&self) -> Pending<bool> {
        self.system.system_sound()
    }

    fn preview(
        &self,
        source: PictureSource,
        bound: (u32, u32),
    ) -> Pending<Result<PictureFrame, CaptureError>> {
        self.system.preview(source, bound)
    }

    fn start(
        &self,
        request: CaptureRequest,
        sink: Arc<dyn CaptureSink>,
    ) -> Pending<Result<CaptureStream, CaptureError>> {
        match (request.picture, &self.link) {
            (PictureSource::Tab, Some(link)) => start(link.clone(), request, sink),
            (PictureSource::Tab, None) => Box::pin(async { Err(CaptureError::BrowserUnavailable) }),
            _ => self.system.start(request, sink),
        }
    }
}

/// The largest picture of a share quality, which Chrome sends at most.
pub fn limit_of(resolution: Resolution) -> Option<PictureLimit> {
    match resolution {
        Resolution::P720 => Some(PictureLimit {
            width: 1280,
            height: 720,
        }),
        Resolution::P1080 => Some(PictureLimit {
            width: 1920,
            height: 1080,
        }),
        Resolution::Source => None,
    }
}

/// The error of a refused `choose`.
pub fn refusal(reason: Refusal, detail: Option<String>) -> CaptureError {
    match reason {
        Refusal::Cancelled => CaptureError::Cancelled,
        Refusal::NotATab => CaptureError::NotATab,
        Refusal::Busy => CaptureError::Failed("the picker of Chrome is open already".into()),
        Refusal::CaptureFailed => CaptureError::Failed(
            detail.unwrap_or_else(|| "Chrome did not capture the tab".to_owned()),
        ),
    }
}

fn factory() -> &'static PeerConnectionFactory {
    static FACTORY: OnceLock<PeerConnectionFactory> = OnceLock::new();
    FACTORY.get_or_init(PeerConnectionFactory::default)
}

fn failed(error: impl std::fmt::Debug) -> CaptureError {
    CaptureError::Failed(format!("the connection to Chrome failed: {error:?}"))
}

/// What the callbacks of the peer connection tell the task of the share.
enum Signal {
    Track(MediaStreamTrack),
    Failed,
}

/// Held by the running capture: dropping it ends the share.
struct Running {
    _stop: oneshot::Sender<()>,
}

fn start(
    link: BrowserLink,
    request: CaptureRequest,
    sink: Arc<dyn CaptureSink>,
) -> Pending<Result<CaptureStream, CaptureError>> {
    Box::pin(async move {
        let mut events = link.subscribe();
        let asked = link.next_request();
        link.send(ToExtension::Choose {
            request: asked,
            frame_rate: request.quality.frame_rate,
            limit: limit_of(request.quality.resolution),
        })
        .map_err(|_| CaptureError::BrowserUnavailable)?;
        let mut starting = Starting {
            link: link.clone(),
            request: asked,
            share: None,
        };
        let (share, offer, sound) = loop {
            match events.recv().await {
                Ok(LinkEvent::Message(FromExtension::Offer {
                    request,
                    share,
                    sdp,
                    sound,
                })) if request == asked => break (share, sdp, sound),
                Ok(LinkEvent::Message(FromExtension::Refused {
                    request,
                    reason,
                    detail,
                })) if request == asked => {
                    starting.finish();
                    return Err(refusal(reason, detail));
                }
                Ok(LinkEvent::Lost) | Err(RecvError::Closed) => {
                    return Err(CaptureError::BrowserUnavailable);
                }
                Ok(LinkEvent::Message(_)) | Err(RecvError::Lagged(_)) => {}
            }
        };
        starting.share = Some(share.clone());
        let session = Session {
            link: link.clone(),
            share: share.clone(),
        };
        let (signals, signalled) = mpsc::unbounded_channel();
        let connection = session.answer(&offer, signals).await?;
        let with_sound = sound && request.sound != super::SoundChoice::None;
        let (first, first_picture) = oneshot::channel();
        let (stop, stopped) = oneshot::channel();
        let task = tokio::spawn(session.run(Wiring {
            connection,
            events,
            signalled,
            sink,
            sound: with_sound,
            first,
            stopped,
        }));
        let (width, height) = match tokio::time::timeout(FIRST_PICTURE, first_picture).await {
            Ok(Ok(Ok(size))) => size,
            Ok(Ok(Err(error))) => return Err(error),
            Ok(Err(_)) => {
                task.abort();
                return Err(CaptureError::Failed("the share of the tab ended".into()));
            }
            Err(_) => {
                drop(stop);
                return Err(CaptureError::Failed(
                    "Chrome sent no picture of the tab".into(),
                ));
            }
        };
        starting.finish();
        let stream = CaptureStream::new(width, height, Running { _stop: stop });
        Ok(if with_sound {
            stream
        } else {
            stream.without_sound()
        })
    })
}

/// A start that has not ended. When the start is dropped, as when the person stops a share
/// whose picker of Chrome is open, the extension is told: before an offer, that the request
/// is cancelled; after it, that the share stops.
struct Starting {
    link: BrowserLink,
    request: u64,
    share: Option<String>,
}

impl Starting {
    /// The start has ended: with a running share, or with a refusal of the extension.
    fn finish(&mut self) {
        self.request = 0;
        self.share = None;
    }
}

impl Drop for Starting {
    fn drop(&mut self) {
        let message = match self.share.take() {
            Some(share) => ToExtension::Stop { share },
            None if self.request != 0 => ToExtension::Cancel {
                request: self.request,
            },
            None => return,
        };
        let _ = self.link.send(message);
    }
}

/// The parts of a running share of a tab that its task holds.
struct Wiring {
    connection: PeerConnection,
    events: broadcast::Receiver<LinkEvent>,
    signalled: mpsc::UnboundedReceiver<Signal>,
    sink: Arc<dyn CaptureSink>,
    sound: bool,
    first: oneshot::Sender<Result<(u32, u32), CaptureError>>,
    stopped: oneshot::Receiver<()>,
}

struct Session {
    link: BrowserLink,
    share: String,
}

impl Session {
    fn stop(&self) {
        let _ = self.link.send(ToExtension::Stop {
            share: self.share.clone(),
        });
    }

    /// Makes the connection, whose callbacks are in place before the offer gives its tracks,
    /// and answers the offer.
    async fn answer(
        &self,
        offer: &str,
        signals: mpsc::UnboundedSender<Signal>,
    ) -> Result<PeerConnection, CaptureError> {
        let connection = factory()
            .create_peer_connection(RtcConfiguration::default())
            .map_err(failed)?;
        let tracks = signals.clone();
        connection.on_track(Some(Box::new(move |event| {
            let _ = tracks.send(Signal::Track(event.track));
        })));
        connection.on_connection_state_change(Some(Box::new(move |state| {
            if state == PeerConnectionState::Failed {
                let _ = signals.send(Signal::Failed);
            }
        })));
        let (link, share) = (self.link.clone(), self.share.clone());
        connection.on_ice_candidate(Some(Box::new(move |candidate: IceCandidate| {
            let _ = link.send(ToExtension::Candidate {
                share: share.clone(),
                candidate: candidate.candidate(),
                mid: Some(candidate.sdp_mid()),
            });
        })));
        let offer = SessionDescription::parse(offer, SdpType::Offer).map_err(failed)?;
        connection
            .set_remote_description(offer)
            .await
            .map_err(failed)?;
        let answer = connection
            .create_answer(AnswerOptions::default())
            .await
            .map_err(failed)?;
        let sdp = answer.to_string();
        connection
            .set_local_description(answer)
            .await
            .map_err(failed)?;
        self.link
            .send(ToExtension::Answer {
                share: self.share.clone(),
                sdp,
            })
            .map_err(|_| CaptureError::BrowserUnavailable)?;
        Ok(connection)
    }

    async fn run(self, wiring: Wiring) {
        let Wiring {
            connection,
            mut events,
            mut signalled,
            sink,
            sound,
            first,
            mut stopped,
        } = wiring;
        let mut first = Some(first);
        let mut pumps = tokio::task::JoinSet::new();
        let (pictures, mut sized) = mpsc::unbounded_channel::<(u32, u32)>();
        let end = |error: CaptureError, first: &mut Option<oneshot::Sender<_>>| match first.take() {
            Some(first) => {
                let _ = first.send(Err(error));
            }
            None => sink.ended(error),
        };
        loop {
            tokio::select! {
                _ = &mut stopped => {
                    self.stop();
                    break;
                }
                event = events.recv() => match event {
                    Ok(LinkEvent::Message(FromExtension::Candidate { share, candidate, mid }))
                        if share == self.share =>
                    {
                        match IceCandidate::parse(mid.as_deref().unwrap_or("0"), 0, &candidate) {
                            Ok(candidate) => {
                                if let Err(error) = connection.add_ice_candidate(candidate).await {
                                    tracing::info!(?error, "a candidate of Chrome was not taken");
                                }
                            }
                            Err(error) => tracing::info!(?error, "a candidate of Chrome was not read"),
                        }
                    }
                    Ok(LinkEvent::Message(FromExtension::Ended { share, .. })) if share == self.share => {
                        end(CaptureError::SourceGone, &mut first);
                        break;
                    }
                    Ok(LinkEvent::Lost) | Err(RecvError::Closed) => {
                        end(CaptureError::BrowserUnavailable, &mut first);
                        break;
                    }
                    Ok(LinkEvent::Message(_)) | Err(RecvError::Lagged(_)) => {}
                },
                signal = signalled.recv() => match signal {
                    Some(Signal::Track(MediaStreamTrack::Video(track))) => {
                        let (sink, pictures) = (sink.clone(), pictures.clone());
                        pumps.spawn(async move {
                            let mut stream = NativeVideoStream::new(track);
                            let mut told = false;
                            while let Some(frame) = stream.next().await {
                                let buffer: Arc<dyn VideoBuffer> = Arc::from(frame.buffer);
                                if !told {
                                    told = true;
                                    let _ = pictures.send((buffer.width(), buffer.height()));
                                }
                                sink.picture(buffer);
                            }
                        });
                    }
                    Some(Signal::Track(MediaStreamTrack::Audio(track))) if sound => {
                        let sink = sink.clone();
                        pumps.spawn(async move {
                            let mut stream = NativeAudioStream::new(track, SOUND_RATE, SOUND_CHANNELS);
                            let mut samples = Vec::new();
                            while let Some(frame) = stream.next().await {
                                samples.clear();
                                samples.extend(frame.data.iter().map(|sample| f32::from(*sample) / 32_768.0));
                                sink.sound(
                                    &samples,
                                    Format {
                                        sample_rate: frame.sample_rate,
                                        channels: u16::try_from(frame.num_channels).unwrap_or(2),
                                    },
                                );
                            }
                        });
                    }
                    Some(Signal::Track(MediaStreamTrack::Audio(_))) => {}
                    Some(Signal::Failed) => {
                        end(failed("the connection state is failed"), &mut first);
                        self.stop();
                        break;
                    }
                    None => {}
                },
                size = sized.recv() => {
                    if let (Some(size), Some(waiting)) = (size, first.take()) {
                        let _ = waiting.send(Ok(size));
                    }
                }
            }
        }
        pumps.abort_all();
        connection.close();
    }
}

#[cfg(any(test, feature = "test-support"))]
pub mod stand_in;
#[cfg(test)]
mod tests;
