//! The soundboard in a call (ADR 0709): this device plays a sound into an audio track of its
//! own beside the microphone track, of source Unknown and named `soundboard`, and mixes the
//! soundboard track of another person only while a play of that person was announced.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Weak};
use std::time::Duration;

use futures_util::StreamExt;
use junto_client_core::protocol::ids::{AccountId, SoundPlayId};
use livekit::options::{AudioEncoding, TrackPublishOptions};
use livekit::prelude::{
    LocalAudioTrack, LocalTrack, LocalTrackPublication, RemoteAudioTrack, RemoteTrackPublication,
    TrackSid, TrackSource,
};
use livekit::webrtc::audio_frame::AudioFrame;
use livekit::webrtc::audio_source::native::NativeAudioSource;
use livekit::webrtc::audio_source::{AudioSourceOptions, RtcAudioSource};
use livekit::webrtc::audio_stream::native::NativeAudioStream;
use tokio::sync::mpsc;
#[cfg(feature = "test-support")]
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use tokio::time::Instant;

use super::{
    Actor, Command, Connection, Engine, PUBLISH_LIMIT, Publication, ShareState, account_of,
};
use crate::audio::playout::{BLOCK_SAMPLES, SourceHandle};
use crate::audio::{FRAME_SAMPLES, PLAYOUT_CHANNELS, SAMPLE_RATE};
use crate::camera::CameraState;

pub const TRACK_NAME: &str = "soundboard";
/// `TrackSource.UNKNOWN` in the protocol of the media server.
const UNKNOWN_SOURCE: i32 = 0;
const BITRATE: u64 = 64_000;
/// The source holds at most twice this much sound before the encoder.
const QUEUE_MS: u32 = 50;
/// Silence after a sound: the queue of the source empties into the encoder, and the queue of
/// a receiver starts (three blocks) and plays out before the track is muted.
const TAIL_FRAMES: usize = 15;
const GATE_MARGIN: Duration = Duration::from_secs(1);
/// How often a track that waits for a picture publication or for the connection checks again.
const WAIT: Duration = Duration::from_millis(100);
const CAPTURE_TRIES: usize = 5;

/// What the person does with the soundboard in a call.
#[derive(Debug, Clone)]
pub enum Soundboard {
    /// The person opened the soundboard: the track is published, muted.
    Prepare,
    /// Plays mono samples at 48 kHz into the track; a running play ends.
    Play(Arc<[i16]>),
    Stop,
    /// Plays mono samples at 48 kHz to this device only.
    Listen(Arc<[i16]>),
    /// The volume of every soundboard sound for this listener: 0.0 to 1.0.
    Volume(f32),
    MutePerson(AccountId, bool),
    /// A play of a person started, of this length.
    Announce {
        person: AccountId,
        play: SoundPlayId,
        length: Duration,
    },
    Ended {
        person: AccountId,
        play: SoundPlayId,
    },
}

impl Soundboard {
    #[cfg(feature = "test-support")]
    fn name(&self) -> &'static str {
        match self {
            Self::Prepare => "prepare",
            Self::Play(_) => "play",
            Self::Stop => "stop",
            Self::Listen(_) => "listen",
            Self::Volume(_) => "volume",
            Self::MutePerson(..) => "mute person",
            Self::Announce { .. } => "announce",
            Self::Ended { .. } => "ended",
        }
    }
}

pub(super) enum Message {
    Asked(Soundboard),
    /// The answer to the publication of the track in the connection of a number.
    Published(u64, Result<LocalTrackPublication, String>),
    /// The track that waits checks again, in the connection of a number.
    Due(u64),
    /// The play of a number has given its last frame.
    Played(u64),
    GateDue,
    #[cfg(feature = "test-support")]
    Check(oneshot::Sender<SoundboardCheck>),
}

/// The soundboard of an engine, for a test.
#[cfg(feature = "test-support")]
#[derive(Debug, Clone, PartialEq)]
pub struct SoundboardCheck {
    /// Every own publication: its name, its source, and whether it is muted.
    pub own: Vec<(String, TrackSource, bool)>,
    /// The sources of the own publications when the soundboard track was published.
    pub beside: Option<Vec<TrackSource>>,
    /// The received soundboard tracks with their gains.
    pub received: Vec<(AccountId, f32)>,
    /// The commands that the engine took.
    pub taken: Vec<&'static str>,
}

/// A remote audio track of this source is a soundboard track, whatever its name: none
/// reaches the voice path.
pub(super) fn takes(source: TrackSource) -> bool {
    source == TrackSource::Unknown
}

/// The gain of a received soundboard track: never above 100 %.
fn gain(volume: f32, muted: bool, open: bool) -> f32 {
    if muted || !open {
        0.0
    } else {
        volume.clamp(0.0, 1.0)
    }
}

/// A picture publication is under way: the camera starts and is not held, or a share starts
/// or publishes its picture (ADR 0737).
fn picture_under_way(
    camera: Option<&CameraState>,
    camera_held: bool,
    shares: &[ShareState],
    pictures_publishing: bool,
) -> bool {
    camera.is_some_and(|state| *state == CameraState::Starting && !camera_held)
        || shares
            .iter()
            .any(|share| matches!(share, ShareState::Starting))
        || pictures_publishing
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    Publish,
    Wait,
    Nothing,
}

fn next_step(connection: Connection, joined: bool, under_way: bool, may_send: bool) -> Step {
    match connection {
        Connection::Connecting | Connection::Reconnecting if !joined => Step::Wait,
        _ if !joined => Step::Nothing,
        _ if under_way => Step::Wait,
        _ if !may_send => Step::Nothing,
        _ => Step::Publish,
    }
}

/// The plays that each person announced, with the time at which each gate closes.
#[derive(Debug, Default)]
struct Gates(HashMap<AccountId, (SoundPlayId, Instant)>);

impl Gates {
    /// Returns whether the gate took the play: an older play does not replace a newer one.
    fn announce(
        &mut self,
        person: AccountId,
        play: SoundPlayId,
        length: Duration,
        now: Instant,
    ) -> bool {
        if self.0.get(&person).is_some_and(|(held, _)| *held > play) {
            return false;
        }
        self.0.insert(person, (play, now + length + GATE_MARGIN));
        true
    }

    fn ended(&mut self, person: AccountId, play: SoundPlayId) {
        if self.0.get(&person).is_some_and(|(held, _)| *held == play) {
            self.0.remove(&person);
        }
    }

    fn open(&self, person: AccountId, now: Instant) -> bool {
        self.0.get(&person).is_some_and(|(_, until)| now < *until)
    }

    fn expire(&mut self, now: Instant) {
        self.0.retain(|_, (_, until)| now < *until);
    }
}

/// The soundboard track of another person in the mix.
struct Received {
    sid: TrackSid,
    source: Arc<SourceHandle>,
    task: JoinHandle<()>,
}

impl Drop for Received {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// A sound on its way: into the own track and the own ear, or to this device only. Its work
/// holds the ear weakly, so the ear leaves the mix when the play is dropped.
struct Play {
    number: u64,
    ear: Arc<SourceHandle>,
    task: JoinHandle<()>,
}

impl Drop for Play {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Track {
    #[default]
    None,
    Waiting,
    Publishing,
    Published,
}

/// The own soundboard track.
#[derive(Default)]
struct Own {
    track: Track,
    source: Option<NativeAudioSource>,
    /// A play asked for before the track was published.
    pending: Option<Arc<[i16]>>,
    play: Option<Play>,
    /// The track is muted, or is to be.
    muted: bool,
}

impl Own {
    /// Starts the pending play on the published track, in place of a running one.
    fn start(
        &mut self,
        number: u64,
        ear: SourceHandle,
        runtime: &tokio::runtime::Handle,
        commands: mpsc::WeakUnboundedSender<Command>,
    ) -> bool {
        if self.track != Track::Published {
            return false;
        }
        let (Some(samples), Some(source)) = (self.pending.take(), self.source.clone()) else {
            return false;
        };
        self.play = None;
        source.clear_buffer();
        self.muted = false;
        let ear = Arc::new(ear);
        let task = runtime.spawn(feed(
            source,
            Arc::downgrade(&ear),
            samples,
            commands,
            number,
        ));
        self.play = Some(Play { number, ear, task });
        true
    }

    fn stop(&mut self) {
        self.pending = None;
        self.play = None;
        if let Some(source) = &self.source {
            source.clear_buffer();
        }
        self.muted = true;
    }

    fn played(&mut self, number: u64) {
        if self.play.as_ref().is_some_and(|play| play.number == number) {
            self.play = None;
            self.muted = true;
        }
    }
}

/// The soundboard of an engine.
pub(super) struct State {
    commands: mpsc::WeakUnboundedSender<Command>,
    /// Counts the ends of connections: an answer of an earlier connection is not used.
    generation: u64,
    own: Own,
    plays: u64,
    received: HashMap<AccountId, Received>,
    gates: Gates,
    volume: f32,
    muted: HashSet<AccountId>,
    listen: Option<Play>,
    #[cfg(feature = "test-support")]
    taken: Vec<&'static str>,
    #[cfg(feature = "test-support")]
    beside: Option<Vec<TrackSource>>,
}

impl State {
    pub(super) fn new(commands: mpsc::WeakUnboundedSender<Command>) -> Self {
        Self {
            commands,
            generation: 0,
            own: Own::default(),
            plays: 0,
            received: HashMap::new(),
            gates: Gates::default(),
            volume: 1.0,
            muted: HashSet::new(),
            listen: None,
            #[cfg(feature = "test-support")]
            taken: Vec::new(),
            #[cfg(feature = "test-support")]
            beside: None,
        }
    }

    /// A received soundboard track was unsubscribed or unpublished.
    pub(super) fn drop_received(&mut self, sid: &TrackSid) {
        self.received.retain(|_, received| received.sid != *sid);
    }

    /// The media connection ended: its own track and its received tracks go.
    pub(super) fn end_connection(&mut self) {
        self.generation += 1;
        self.own = Own::default();
        self.received.clear();
        self.listen = None;
    }

    /// A soundboard track of this person with another identifier is received already.
    fn second_track(&self, person: AccountId, sid: &TrackSid) -> bool {
        self.received
            .get(&person)
            .is_some_and(|held| held.sid != *sid)
    }

    fn gain_of(&self, person: AccountId, now: Instant) -> f32 {
        gain(
            self.volume,
            self.muted.contains(&person),
            self.gates.open(person, now),
        )
    }

    fn sync_gains(&self) {
        let now = Instant::now();
        for (person, received) in &self.received {
            received.source.set_gain(self.gain_of(*person, now));
        }
    }

    fn tell_later(&self, after: Duration, message: Message) {
        let commands = self.commands.clone();
        tokio::spawn(async move {
            tokio::time::sleep(after).await;
            tell(&commands, message);
        });
    }
}

fn tell(commands: &mpsc::WeakUnboundedSender<Command>, message: Message) {
    if let Some(commands) = commands.upgrade() {
        let _ = commands.send(Command::Soundboard(message));
    }
}

fn stereo(frame: &[i16; FRAME_SAMPLES]) -> [i16; BLOCK_SAMPLES] {
    let mut block = [0i16; BLOCK_SAMPLES];
    for (pair, sample) in block
        .as_chunks_mut::<PLAYOUT_CHANNELS>()
        .0
        .iter_mut()
        .zip(frame)
    {
        pair.fill(*sample);
    }
    block
}

fn frames(samples: &[i16]) -> impl Iterator<Item = [i16; FRAME_SAMPLES]> + '_ {
    samples.chunks(FRAME_SAMPLES).map(|part| {
        let mut frame = [0i16; FRAME_SAMPLES];
        frame[..part.len()].copy_from_slice(part);
        frame
    })
}

/// Gives one frame to the source. Right after a clear the source can refuse a frame for up
/// to 10 ms: the frame is given again.
async fn capture(source: &NativeAudioSource, frame: &[i16; FRAME_SAMPLES]) {
    let frame = AudioFrame {
        data: frame[..].into(),
        sample_rate: SAMPLE_RATE,
        num_channels: 1,
        samples_per_channel: FRAME_SAMPLES as u32,
    };
    for _ in 0..CAPTURE_TRIES {
        if source.capture_frame(&frame).await.is_ok() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// Plays a sound into the own track and into the own ear, then the silence after it. The
/// source takes the frames at their time, so the ear gets them at that time too.
async fn feed(
    source: NativeAudioSource,
    ear: Weak<SourceHandle>,
    samples: Arc<[i16]>,
    commands: mpsc::WeakUnboundedSender<Command>,
    number: u64,
) {
    for frame in frames(&samples) {
        if let Some(ear) = ear.upgrade() {
            ear.push(&stereo(&frame));
        }
        capture(&source, &frame).await;
    }
    let silence = [0i16; FRAME_SAMPLES];
    for _ in 0..TAIL_FRAMES {
        capture(&source, &silence).await;
    }
    tell(&commands, Message::Played(number));
}

async fn listen(ear: Weak<SourceHandle>, samples: Arc<[i16]>) {
    let mut tick = tokio::time::interval(Duration::from_millis(10));
    for frame in frames(&samples) {
        tick.tick().await;
        let Some(ear) = ear.upgrade() else {
            return;
        };
        ear.push(&stereo(&frame));
    }
}

async fn carry(mut stream: NativeAudioStream, source: Arc<SourceHandle>) {
    while let Some(frame) = stream.next().await {
        source.push(&frame.data);
    }
}

impl Engine {
    pub fn soundboard(&self, command: Soundboard) {
        let _ = self
            .commands
            .send(Command::Soundboard(Message::Asked(command)));
    }

    /// The soundboard of this engine now. Nothing when the engine has ended.
    #[cfg(feature = "test-support")]
    pub fn soundboard_check(
        &self,
    ) -> impl Future<Output = Option<SoundboardCheck>> + Send + 'static + use<> {
        let (reply, check) = oneshot::channel();
        let _ = self
            .commands
            .send(Command::Soundboard(Message::Check(reply)));
        async move { check.await.ok() }
    }
}

impl Actor {
    pub(super) fn soundboard(&mut self, message: Message) {
        match message {
            Message::Asked(asked) => {
                #[cfg(feature = "test-support")]
                self.soundboard.taken.push(asked.name());
                self.soundboard_asked(asked);
            }
            Message::Published(generation, result) => {
                self.soundboard_published(generation, result);
            }
            Message::Due(generation) => {
                if generation == self.soundboard.generation
                    && self.soundboard.own.track == Track::Waiting
                {
                    self.soundboard.own.track = Track::None;
                    self.publish_soundboard();
                }
            }
            Message::Played(number) => {
                self.soundboard.own.played(number);
                self.apply_soundboard_mute();
            }
            Message::GateDue => {
                self.soundboard.gates.expire(Instant::now());
                self.soundboard.sync_gains();
            }
            #[cfg(feature = "test-support")]
            Message::Check(reply) => {
                let _ = reply.send(self.soundboard_check());
            }
        }
    }

    fn soundboard_asked(&mut self, asked: Soundboard) {
        let board = &mut self.soundboard;
        match asked {
            Soundboard::Prepare => self.publish_soundboard(),
            Soundboard::Play(samples) => {
                board.own.pending = Some(samples);
                self.publish_soundboard();
                self.start_soundboard_play();
            }
            Soundboard::Stop => {
                board.own.stop();
                board.listen = None;
                self.apply_soundboard_mute();
            }
            Soundboard::Listen(samples) => {
                if self.joined() {
                    let ear = Arc::new(self.mixer.add(self.soundboard.volume));
                    let task = self.runtime.spawn(listen(Arc::downgrade(&ear), samples));
                    self.soundboard.listen = Some(Play {
                        number: 0,
                        ear,
                        task,
                    });
                }
            }
            Soundboard::Volume(volume) => {
                board.volume = volume.clamp(0.0, 1.0);
                for play in board.own.play.iter().chain(&board.listen) {
                    play.ear.set_gain(board.volume);
                }
                board.sync_gains();
            }
            Soundboard::MutePerson(person, muted) => {
                if muted {
                    board.muted.insert(person);
                } else {
                    board.muted.remove(&person);
                }
                board.sync_gains();
            }
            Soundboard::Announce {
                person,
                play,
                length,
            } => {
                if board.gates.announce(person, play, length, Instant::now()) {
                    board.tell_later(length + GATE_MARGIN, Message::GateDue);
                }
                board.sync_gains();
            }
            Soundboard::Ended { person, play } => {
                board.gates.ended(person, play);
                board.sync_gains();
            }
        }
    }

    fn picture_publication_under_way(&self) -> bool {
        let state = self.state.borrow();
        let shares: Vec<ShareState> = state.own_shares.values().cloned().collect();
        let publishing = self
            .own_shares
            .values()
            .any(|share| matches!(share.picture, Publication::Publishing));
        picture_under_way(
            self.camera.as_ref().map(|_| &state.camera),
            self.controls.camera_held,
            &shares,
            publishing,
        )
    }

    /// Publishes the own track, once a connection holds and no picture publication is
    /// under way (ADR 0737). It stays until the connection ends.
    fn publish_soundboard(&mut self) {
        if self.soundboard.own.track != Track::None {
            return;
        }
        let step = next_step(
            self.connection(),
            self.joined(),
            self.picture_publication_under_way(),
            self.may_send(UNKNOWN_SOURCE),
        );
        match step {
            Step::Wait => {
                self.soundboard.own.track = Track::Waiting;
                let generation = self.soundboard.generation;
                self.soundboard.tell_later(WAIT, Message::Due(generation));
                return;
            }
            Step::Nothing => {
                self.soundboard.own.pending = None;
                return;
            }
            Step::Publish => {}
        }
        let Some(room) = &self.room else {
            return;
        };
        let source = NativeAudioSource::new(
            AudioSourceOptions {
                echo_cancellation: false,
                noise_suppression: false,
                auto_gain_control: false,
            },
            SAMPLE_RATE,
            1,
            QUEUE_MS,
        );
        let track =
            LocalAudioTrack::create_audio_track(TRACK_NAME, RtcAudioSource::Native(source.clone()));
        let options = TrackPublishOptions {
            source: TrackSource::Unknown,
            audio_encoding: Some(AudioEncoding {
                max_bitrate: BITRATE,
            }),
            dtx: false,
            red: false,
            ..TrackPublishOptions::default()
        };
        let participant = room.local_participant();
        #[cfg(feature = "test-support")]
        {
            self.soundboard.beside = Some(
                participant
                    .track_publications()
                    .values()
                    .map(|publication| publication.source())
                    .collect(),
            );
        }
        self.soundboard.own.source = Some(source);
        self.soundboard.own.track = Track::Publishing;
        let (generation, commands) = (self.soundboard.generation, self.soundboard.commands.clone());
        self.runtime.spawn(async move {
            let publishing = participant.publish_track(LocalTrack::Audio(track), options);
            let result = match tokio::time::timeout(PUBLISH_LIMIT, publishing).await {
                Ok(Ok(publication)) => Ok(publication),
                Ok(Err(error)) => Err(error.to_string()),
                Err(_) => Err("no answer of the media server".to_owned()),
            };
            tell(&commands, Message::Published(generation, result));
        });
    }

    fn soundboard_published(
        &mut self,
        generation: u64,
        result: Result<LocalTrackPublication, String>,
    ) {
        let current = generation == self.soundboard.generation
            && self.soundboard.own.track == Track::Publishing;
        match result {
            Ok(publication) if current => {
                tracing::info!(track = %publication.sid(), "the soundboard track was published");
                self.soundboard.own.track = Track::Published;
                if !self.start_soundboard_play() && self.soundboard.own.play.is_none() {
                    self.soundboard.own.muted = true;
                    self.apply_soundboard_mute();
                }
            }
            Ok(publication) => self.withdraw(publication),
            Err(error) if current => {
                tracing::info!(%error, "the soundboard track was not published");
                self.soundboard.own = Own::default();
            }
            Err(_) => {}
        }
    }

    fn start_soundboard_play(&mut self) -> bool {
        let board = &mut self.soundboard;
        if board.own.track != Track::Published || board.own.pending.is_none() {
            return false;
        }
        board.plays += 1;
        let ear = self.mixer.add(board.volume);
        let started = board
            .own
            .start(board.plays, ear, &self.runtime, board.commands.clone());
        self.apply_soundboard_mute();
        started
    }

    /// The own publication, found by its name: after a new connection of the call library it
    /// has another identifier.
    fn soundboard_publication(&self) -> Option<LocalTrackPublication> {
        self.room.as_ref().and_then(|room| {
            room.local_participant()
                .track_publications()
                .into_values()
                .find(|publication| publication.name() == TRACK_NAME)
        })
    }

    fn apply_soundboard_mute(&self) {
        let muted = self.soundboard.own.muted;
        if let Some(publication) = self.soundboard_publication()
            && publication.is_muted() != muted
        {
            if muted {
                publication.mute();
            } else {
                publication.unmute();
            }
        }
    }

    /// A soundboard track of another person was subscribed. One track per person is
    /// mixed; another one of the same person is unsubscribed.
    pub(super) fn soundboard_received(
        &mut self,
        track: &RemoteAudioTrack,
        publication: RemoteTrackPublication,
        identity: &str,
    ) {
        let sid = publication.sid();
        let Some(person) = account_of(identity) else {
            publication.set_subscribed(false);
            return;
        };
        if self.soundboard.second_track(person, &sid) {
            tracing::info!(track = %sid, "a second soundboard track of a person is not received");
            publication.set_subscribed(false);
            return;
        }
        let source = Arc::new(
            self.mixer
                .add(self.soundboard.gain_of(person, Instant::now())),
        );
        let stream = NativeAudioStream::new(
            track.rtc_track(),
            SAMPLE_RATE as i32,
            PLAYOUT_CHANNELS as i32,
        );
        let task = self.runtime.spawn(carry(stream, source.clone()));
        self.soundboard
            .received
            .insert(person, Received { sid, source, task });
    }

    #[cfg(feature = "test-support")]
    fn soundboard_check(&self) -> SoundboardCheck {
        let own = self.room.as_ref().map_or_else(Vec::new, |room| {
            let mut own: Vec<_> = room
                .local_participant()
                .track_publications()
                .into_values()
                .map(|publication| {
                    (
                        publication.name(),
                        publication.source(),
                        publication.is_muted(),
                    )
                })
                .collect();
            own.sort_by(|a, b| a.0.cmp(&b.0));
            own
        });
        let now = Instant::now();
        let mut received: Vec<_> = self
            .soundboard
            .received
            .keys()
            .map(|person| (*person, self.soundboard.gain_of(*person, now)))
            .collect();
        received.sort_by_key(|(person, _)| *person);
        SoundboardCheck {
            own,
            beside: self.soundboard.beside.clone(),
            received,
            taken: self.soundboard.taken.clone(),
        }
    }
}

#[cfg(test)]
#[path = "soundboard_tests.rs"]
mod tests;
