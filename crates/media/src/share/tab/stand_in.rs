//! A stand-in of the Junto browser extension for the tests (ADR 0737): the host side of the
//! link of a client, and a WebRTC sender of a picture and a tone in this process, as the
//! offscreen document of the extension sends a tab.

use std::f32::consts::TAU;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use junto_client_core::browser::frames::{read_message_async, write_message_async};
use junto_client_core::browser::host::reach;
use junto_client_core::browser::messages::{
    FromExtension, PROTOCOL_VERSION, PictureLimit, Refusal, ToExtension,
};
use livekit::webrtc::audio_frame::AudioFrame;
use livekit::webrtc::audio_source::AudioSourceOptions;
use livekit::webrtc::audio_source::native::NativeAudioSource;
use livekit::webrtc::ice_candidate::IceCandidate;
use livekit::webrtc::peer_connection::{OfferOptions, PeerConnection};
use livekit::webrtc::peer_connection_factory::native::PeerConnectionFactoryExt;
use livekit::webrtc::peer_connection_factory::{PeerConnectionFactory, RtcConfiguration};
use livekit::webrtc::session_description::{SdpType, SessionDescription};
use livekit::webrtc::video_frame::{I420Buffer, VideoFrame, VideoRotation};
use livekit::webrtc::video_source::VideoResolution;
use livekit::webrtc::video_source::native::NativeVideoSource;
use tokio::net::TcpStream;
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::sync::mpsc;

/// The longest wait for a message of the client.
pub const WAIT: Duration = Duration::from_secs(20);
/// The size of the picture of the tab.
pub const TAB_SIZE: (u32, u32) = (640, 360);

fn failed(error: impl std::fmt::Debug) -> io::Error {
    io::Error::other(format!("{error:?}"))
}

fn timed_out(what: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::TimedOut,
        format!("no {what} within {WAIT:?}"),
    )
}

/// The extension: the host side of the link of the client.
pub struct Extension {
    reader: OwnedReadHalf,
    writer: OwnedWriteHalf,
}

/// A choice of the client: its request, frame rate and largest picture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Choice {
    pub request: u64,
    pub frame_rate: u32,
    pub limit: Option<PictureLimit>,
}

impl Extension {
    /// Connects to the client of the data directory at `root` as the host does, reads its
    /// hello and answers it.
    pub async fn connect(root: &Path) -> io::Result<Self> {
        let root = root.to_owned();
        let stream = tokio::task::spawn_blocking(move || reach(&root))
            .await
            .map_err(io::Error::other)?
            .map_err(|error| io::Error::other(error.to_string()))?;
        stream.set_nonblocking(true)?;
        let (reader, writer) = TcpStream::from_std(stream)?.into_split();
        let mut extension = Self { reader, writer };
        match extension.receive().await? {
            ToExtension::Hello { .. } => {}
            other => return Err(io::Error::other(format!("expected a hello, got {other:?}"))),
        }
        extension
            .send(&FromExtension::Hello {
                version: PROTOCOL_VERSION,
            })
            .await?;
        Ok(extension)
    }

    pub async fn receive(&mut self) -> io::Result<ToExtension> {
        tokio::time::timeout(WAIT, read_message_async(&mut self.reader))
            .await
            .map_err(|_| timed_out("message of the client"))??
            .ok_or_else(|| io::Error::from(io::ErrorKind::UnexpectedEof))
    }

    /// The next message of the client, however long it takes.
    pub async fn receive_later(&mut self) -> io::Result<ToExtension> {
        read_message_async(&mut self.reader)
            .await?
            .ok_or_else(|| io::Error::from(io::ErrorKind::UnexpectedEof))
    }

    pub async fn send(&mut self, message: &FromExtension) -> io::Result<()> {
        write_message_async(&mut self.writer, message).await
    }

    /// Waits for the next choice of the client.
    pub async fn choose(&mut self) -> io::Result<Choice> {
        match self.receive().await? {
            ToExtension::Choose {
                request,
                frame_rate,
                limit,
            } => Ok(Choice {
                request,
                frame_rate,
                limit,
            }),
            other => Err(io::Error::other(format!(
                "expected a choice, got {other:?}"
            ))),
        }
    }
}

/// A tab that the extension sends: a peer connection with a picture and, when asked, a tone.
pub struct Tab {
    connection: PeerConnection,
    candidates: mpsc::UnboundedReceiver<IceCandidate>,
    sending: tokio::task::JoinHandle<()>,
}

impl Tab {
    /// Makes the connection with its tracks and its offer. `tone`: the frequency of the
    /// sound of the tab, or no sound.
    pub async fn offer(tone: Option<f32>) -> io::Result<(Self, String)> {
        let factory = PeerConnectionFactory::default();
        let connection = factory
            .create_peer_connection(RtcConfiguration::default())
            .map_err(failed)?;
        let (found, candidates) = mpsc::unbounded_channel();
        connection.on_ice_candidate(Some(Box::new(move |candidate| {
            let _ = found.send(candidate);
        })));
        let picture = NativeVideoSource::new(
            VideoResolution {
                width: TAB_SIZE.0,
                height: TAB_SIZE.1,
            },
            true,
        );
        let video = factory.create_video_track("tab-picture", picture.clone());
        connection
            .add_track(video.into(), &["tab"])
            .map_err(failed)?;
        let sound = match tone {
            Some(hertz) => {
                let source = NativeAudioSource::new(AudioSourceOptions::default(), 48_000, 2, 100);
                let audio = factory.create_audio_track("tab-sound", source.clone());
                connection
                    .add_track(audio.into(), &["tab"])
                    .map_err(failed)?;
                Some((source, hertz))
            }
            None => None,
        };
        let sending = tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_millis(10));
            let mut step = 0u64;
            let mut phase = 0f32;
            loop {
                tick.tick().await;
                if step.is_multiple_of(3) {
                    let frame = VideoFrame::new(
                        VideoRotation::VideoRotation0,
                        I420Buffer::new(TAB_SIZE.0, TAB_SIZE.1),
                    );
                    picture.capture_frame(&frame);
                }
                if let Some((source, hertz)) = &sound {
                    let mut samples = Vec::with_capacity(960);
                    for _ in 0..480 {
                        let value = (phase.sin() * 12_000.0) as i16;
                        samples.extend([value, value]);
                        phase = (phase + TAU * hertz / 48_000.0) % TAU;
                    }
                    let frame = AudioFrame {
                        data: samples.into(),
                        sample_rate: 48_000,
                        num_channels: 2,
                        samples_per_channel: 480,
                    };
                    let _ = source.capture_frame(&frame).await;
                }
                step += 1;
            }
        });
        let offer = connection
            .create_offer(OfferOptions::default())
            .await
            .map_err(failed)?;
        let sdp = offer.to_string();
        connection
            .set_local_description(offer)
            .await
            .map_err(failed)?;
        Ok((
            Self {
                connection,
                candidates,
                sending,
            },
            sdp,
        ))
    }

    /// Takes the answer and the candidates of the client and sends its own, until the client
    /// sends another message, which it returns.
    pub async fn exchange(
        &mut self,
        extension: &mut Extension,
        share: &str,
    ) -> io::Result<ToExtension> {
        loop {
            tokio::select! {
                Some(candidate) = self.candidates.recv() => {
                    extension
                        .send(&FromExtension::Candidate {
                            share: share.to_owned(),
                            candidate: candidate.candidate(),
                            mid: Some(candidate.sdp_mid()),
                        })
                        .await?;
                }
                message = extension.receive_later() => match message? {
                    ToExtension::Answer { share: answered, sdp } if answered == share => {
                        let answer = SessionDescription::parse(&sdp, SdpType::Answer).map_err(failed)?;
                        self.connection.set_remote_description(answer).await.map_err(failed)?;
                    }
                    ToExtension::Candidate { share: of, candidate, mid } if of == share => {
                        let candidate = IceCandidate::parse(mid.as_deref().unwrap_or("0"), 0, &candidate)
                            .map_err(failed)?;
                        let _ = self.connection.add_ice_candidate(candidate).await;
                    }
                    other => return Ok(other),
                },
            }
        }
    }
}

impl Drop for Tab {
    fn drop(&mut self) {
        self.sending.abort();
        self.connection.close();
    }
}

/// What the extension answers to one choice of the client.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Answer {
    Refuse(Refusal),
    /// Sends a tab, with a tone of this frequency or without sound, until the client stops
    /// it.
    Offer {
        tone: Option<f32>,
    },
}

/// An extension that runs on a thread of its own and answers the choices of the client in
/// order, for a test whose own thread is not a runtime.
pub struct Played {
    received: Arc<Mutex<Vec<ToExtension>>>,
    thread: Option<std::thread::JoinHandle<io::Result<()>>>,
}

impl Played {
    /// Connects to the client of the data directory at `root` and plays `answers`.
    pub fn start(root: PathBuf, answers: Vec<Answer>) -> Self {
        let received = Arc::new(Mutex::new(Vec::new()));
        let kept = received.clone();
        let thread = std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()?;
            runtime.block_on(play(&root, answers, &kept))
        });
        Self {
            received,
            thread: Some(thread),
        }
    }

    /// The messages of the client after its hello: choices, stops, cancellations.
    pub fn received(&self) -> Vec<ToExtension> {
        self.received
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Waits for the end of the answers, and gives the messages of the client.
    pub fn finish(mut self) -> io::Result<Vec<ToExtension>> {
        match self.thread.take().map(std::thread::JoinHandle::join) {
            Some(Ok(result)) => result.map(|()| self.received()),
            Some(Err(_)) => Err(io::Error::other("the stand-in of the extension panicked")),
            None => Ok(self.received()),
        }
    }
}

async fn play(
    root: &Path,
    answers: Vec<Answer>,
    received: &Mutex<Vec<ToExtension>>,
) -> io::Result<()> {
    let keep = |message: &ToExtension| {
        received
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(message.clone());
    };
    let mut extension = Extension::connect(root).await?;
    for (number, answer) in answers.into_iter().enumerate() {
        let choice = extension.choose().await?;
        keep(&ToExtension::Choose {
            request: choice.request,
            frame_rate: choice.frame_rate,
            limit: choice.limit,
        });
        match answer {
            Answer::Refuse(reason) => {
                extension
                    .send(&FromExtension::Refused {
                        request: choice.request,
                        reason,
                        detail: None,
                    })
                    .await?;
            }
            Answer::Offer { tone } => {
                let share = format!("share-{number}");
                let (mut tab, sdp) = Tab::offer(tone).await?;
                extension
                    .send(&FromExtension::Offer {
                        request: choice.request,
                        share: share.clone(),
                        sdp,
                        sound: tone.is_some(),
                    })
                    .await?;
                let ended = tab.exchange(&mut extension, &share).await?;
                keep(&ended);
            }
        }
    }
    Ok(())
}
