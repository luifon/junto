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
    ConnectionState, LocalAudioTrack, LocalTrack, LocalTrackPublication, RemoteAudioTrack,
    RemoteTrackPublication, TrackSid, TrackSource,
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

use super::share::Arriving;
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
/// The longest sound of the protocol: no announce keeps a gate or its timer longer.
const LONGEST_SOUND: Duration =
    Duration::from_secs(junto_client_core::protocol::soundboard::LONGEST_SECONDS as u64);
/// How often a track that waits for a picture publication or for the connection checks again,
/// and how often the mute state is applied again while the publication is gone.
const WAIT: Duration = Duration::from_millis(100);
/// The longest wait for a publication: then the next prepare or play tries again.
const WAIT_LIMIT: Duration = Duration::from_secs(30);
/// The longest time for which the mute state is applied again: a publication that the call
/// library publishes again is back within it.
const MUTE_LIMIT: Duration = Duration::from_secs(10);
const CAPTURE_TRIES: usize = 5;

#[derive(Debug, Clone)]
pub enum Soundboard {
    /// The person opened the soundboard: the track is published, muted.
    Prepare,
    /// Plays mono samples at 48 kHz into the track; a running play ends. The time is when the
    /// media library took the command.
    Play(Arc<[i16]>, Instant),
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
            Self::Play(..) => "play",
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
    /// The listen of a number has given its last frame.
    Listened(u64),
    /// The mute state is applied again, in the connection of a number.
    MuteDue(u64),
    #[cfg(feature = "test-support")]
    Check(oneshot::Sender<SoundboardCheck>),
    /// Withdraws the own publication, as the media server can.
    #[cfg(feature = "test-support")]
    Withdraw,
    /// Publishes a second track named as the own track, outside the state, as the call library
    /// can hold one from before a new publication.
    #[cfg(feature = "test-support")]
    Stray,
}

#[cfg(feature = "test-support")]
#[derive(Debug, Clone, PartialEq)]
pub struct SoundboardCheck {
    /// Every own publication: its name, its source, and whether it is muted.
    pub own: Vec<(String, TrackSource, bool)>,
    /// The sources of the own publications when the soundboard track was published.
    pub beside: Option<Vec<TrackSource>>,
    /// The received soundboard tracks with the gains that their sources were given last.
    pub received: Vec<(AccountId, f32)>,
    pub taken: Vec<&'static str>,
    /// Each answer of the guard before a publication: whether a picture publication was
    /// under way.
    pub guards: Vec<bool>,
    /// For each answer to a publication of the own track: whether the publication was muted,
    /// as the call library sent it to the media server.
    pub published_muted: Vec<bool>,
    /// The people whose gate has not been closed, by the end of the play or by its time.
    pub unclosed: Vec<AccountId>,
    pub listening: bool,
}

/// A remote audio track of this source is a soundboard track, whatever its name: none
/// reaches the voice path.
pub(super) fn takes(source: TrackSource) -> bool {
    source == TrackSource::Unknown
}

/// A volume of the soundboard: 0.0 to 1.0, and 0.0 for a number that is not finite.
fn volume_of(volume: f32) -> f32 {
    if volume.is_finite() {
        volume.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// The gain of a received soundboard track: never above 100 %.
fn gain(volume: f32, muted: bool, open: bool) -> f32 {
    if muted || !open {
        0.0
    } else {
        volume_of(volume)
    }
}

/// A picture publication is under way: the camera starts and is not held, a share starts or
/// publishes its picture, or the picture track of an ended share has not been answered
/// (ADR 0737).
fn picture_under_way(
    camera: Option<&CameraState>,
    camera_held: bool,
    shares: &[ShareState],
    pictures_publishing: bool,
    pictures_arriving: bool,
) -> bool {
    camera.is_some_and(|state| *state == CameraState::Starting && !camera_held)
        || shares
            .iter()
            .any(|share| matches!(share, ShareState::Starting))
        || pictures_publishing
        || pictures_arriving
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    Publish,
    Wait,
    Nothing,
}

/// While the call library connects anew it holds a lock in which a publication waits until
/// it times out: the track waits.
fn next_step(connection: Connection, joined: bool, under_way: bool, may_send: bool) -> Step {
    match connection {
        Connection::Connecting | Connection::Reconnecting => Step::Wait,
        _ if !joined => Step::Nothing,
        _ if under_way => Step::Wait,
        _ if !may_send => Step::Nothing,
        _ => Step::Publish,
    }
}

/// The connection holds only while the engine and the room both say so: the room starts a full
/// new connection, and takes the publications out to publish them again, before the engine
/// hears of it.
fn connection_now(cached: Connection, live: Option<ConnectionState>) -> Connection {
    match (cached, live) {
        (Connection::Connected, Some(ConnectionState::Connected)) => Connection::Connected,
        (Connection::Connected, _) => Connection::Reconnecting,
        (cached, _) => cached,
    }
}

/// The publications named as the own track other than the new one.
fn strays(
    publications: impl IntoIterator<Item = (TrackSid, String)>,
    new: &TrackSid,
) -> Vec<TrackSid> {
    publications
        .into_iter()
        .filter(|(sid, name)| name == TRACK_NAME && sid != new)
        .map(|(sid, _)| sid)
        .collect()
}

/// A publication as the mute reads it: its track, with the mute state of the track. Without
/// a track a publication reads the mute state of its first metadata.
#[derive(Debug, Clone, PartialEq)]
struct Seen {
    track: Option<(TrackSid, bool)>,
}

impl Seen {
    fn of(publication: &LocalTrackPublication) -> Self {
        Self {
            track: publication
                .track()
                .map(|track| (track.sid(), track.is_muted())),
        }
    }
}

/// The mute is settled only on the publication that is in the map after it was given, with
/// the track that it was given to, and with that state on the track.
fn mute_settled(before: &Seen, after: Option<&Seen>, muted: bool) -> bool {
    match (&before.track, after.and_then(|after| after.track.as_ref())) {
        (Some((looked_up, _)), Some((sid, track_muted))) => {
            looked_up == sid && *track_muted == muted
        }
        _ => false,
    }
}

/// The own publication is gone while the connection holds: the call library did not publish
/// it again after it connected anew, or the media server withdrew it.
fn publication_lost(track: Track, connection: Connection, found: bool) -> bool {
    track == Track::Published && connection == Connection::Connected && !found
}

/// The wait for a publication goes on while a prepare or a play waits, for a bounded time.
fn wait_goes_on(now: Instant, since: Instant, prepared: bool, pending: bool) -> bool {
    (prepared || pending) && now.saturating_duration_since(since) < WAIT_LIMIT
}

/// The time that a publication may take: a publication started in a wait ends with the wait.
fn publish_limit(now: Instant, waiting_since: Option<Instant>) -> Duration {
    waiting_since.map_or(PUBLISH_LIMIT, |since| {
        PUBLISH_LIMIT.min(WAIT_LIMIT.saturating_sub(now.saturating_duration_since(since)))
    })
}

/// The mute state is applied again while the publication is gone, for a bounded time.
fn mute_again(track: Track, settled: bool, since: Instant, now: Instant) -> bool {
    track == Track::Published && !settled && now.saturating_duration_since(since) < MUTE_LIMIT
}

fn sound_length(samples: usize) -> Duration {
    let samples = u64::try_from(samples).unwrap_or(u64::MAX);
    Duration::from_micros(samples.saturating_mul(1_000_000) / u64::from(SAMPLE_RATE))
}

fn own_source() -> NativeAudioSource {
    NativeAudioSource::new(
        AudioSourceOptions {
            echo_cancellation: false,
            noise_suppression: false,
            auto_gain_control: false,
        },
        SAMPLE_RATE,
        1,
        QUEUE_MS,
    )
}

/// The own track, muted from its start: the call library sends the mute state of a track
/// with its publication, and the listeners see that state first.
fn own_track(source: &NativeAudioSource) -> LocalAudioTrack {
    let track =
        LocalAudioTrack::create_audio_track(TRACK_NAME, RtcAudioSource::Native(source.clone()));
    track.mute();
    track
}

/// A play asked for before the track was published. It starts at the latest after its length
/// and the margin of the gates from the time it was asked for: the listeners heard of it then.
struct Pending {
    samples: Arc<[i16]>,
    latest: Instant,
}

impl Pending {
    fn new(samples: Arc<[i16]>, asked: Instant) -> Self {
        let latest = asked
            .checked_add(sound_length(samples.len()).saturating_add(GATE_MARGIN))
            .unwrap_or(asked);
        Self { samples, latest }
    }
}

/// The newest play that each person announced, and while its gate is open the time at which
/// it closes. The newest play stays after its end for the life of the engine, so that a late
/// or repeated announce of it or of an older play changes nothing.
#[derive(Debug, Default)]
struct Gates(HashMap<AccountId, (SoundPlayId, Option<Instant>)>);

impl Gates {
    /// Returns whether the gate took the play.
    fn announce(
        &mut self,
        person: AccountId,
        play: SoundPlayId,
        length: Duration,
        now: Instant,
    ) -> bool {
        if self.0.get(&person).is_some_and(|(held, _)| *held >= play) {
            return false;
        }
        let Some(until) = now
            .checked_add(length)
            .and_then(|until| until.checked_add(GATE_MARGIN))
        else {
            return false;
        };
        self.0.insert(person, (play, Some(until)));
        true
    }

    fn ended(&mut self, person: AccountId, play: SoundPlayId) {
        if let Some((held, until)) = self.0.get_mut(&person)
            && *held == play
        {
            *until = None;
        }
    }

    fn open(&self, person: AccountId, now: Instant) -> bool {
        self.0
            .get(&person)
            .and_then(|(_, until)| *until)
            .is_some_and(|until| now < until)
    }

    #[cfg(feature = "test-support")]
    fn unclosed(&self) -> Vec<AccountId> {
        let mut unclosed: Vec<AccountId> = self
            .0
            .iter()
            .filter(|(_, (_, until))| until.is_some())
            .map(|(person, _)| *person)
            .collect();
        unclosed.sort();
        unclosed
    }

    fn expire(&mut self, now: Instant) {
        for (_, until) in self.0.values_mut() {
            if until.is_some_and(|until| now >= until) {
                *until = None;
            }
        }
    }
}

struct Received {
    sid: TrackSid,
    source: Arc<SourceHandle>,
    task: JoinHandle<()>,
    /// The gain that the source was given last.
    gain: f32,
}

impl Drop for Received {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[derive(Default)]
struct Task(Option<JoinHandle<()>>);

impl Drop for Task {
    fn drop(&mut self) {
        if let Some(task) = &self.0 {
            task.abort();
        }
    }
}

/// The tasks that give frames to the own source or empty it. Each holds the turn of the source
/// for its whole life, so a task starts its work only once every earlier one has ended: an
/// abort does not end a poll that runs on another thread, and the turn is given back only when
/// the task is dropped after that poll. The engine aborts every task that it has not seen end.
#[derive(Default)]
struct Work {
    turn: Arc<tokio::sync::Mutex<()>>,
    tasks: Vec<JoinHandle<()>>,
}

impl Work {
    fn abort(&mut self) {
        self.tasks.retain(|task| !task.is_finished());
        for task in &self.tasks {
            task.abort();
        }
    }

    /// Aborts every earlier task and starts `work` once they have ended.
    fn replace(
        &mut self,
        runtime: &tokio::runtime::Handle,
        work: impl Future<Output = ()> + Send + 'static,
    ) {
        self.abort();
        let turn = self.turn.clone();
        self.tasks.push(runtime.spawn(async move {
            let _turn = turn.lock_owned().await;
            work.await;
        }));
    }
}

impl Drop for Work {
    fn drop(&mut self) {
        self.abort();
    }
}

/// A sound on its way into the own ear, or to this device only. Its work holds the ear weakly,
/// so the ear leaves the mix when the play is dropped.
struct Play {
    number: u64,
    ear: Arc<SourceHandle>,
}

struct Listening {
    play: Play,
    _task: Task,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Track {
    #[default]
    None,
    Waiting,
    Publishing,
    Published,
}

#[derive(Default)]
struct Own {
    track: Track,
    source: Option<NativeAudioSource>,
    /// The identifier of the own publication at its answer.
    sid: Option<TrackSid>,
    pending: Option<Pending>,
    /// A prepare waits for the publication.
    prepared: bool,
    waiting_since: Option<Instant>,
    play: Option<Play>,
    /// The work on the source: the frames of a play, or the clear after a stop.
    work: Work,
    /// The track is muted, or is to be.
    muted: bool,
    /// Since when the mute state is applied again.
    mute_since: Option<Instant>,
    /// The next play holds its thread inside a poll before its first frame reaches the source.
    #[cfg(test)]
    in_poll: Option<Arc<tests::Hook>>,
    /// The next play holds its thread after it emptied the source.
    #[cfg(test)]
    cleared: Option<Arc<tests::Hook>>,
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
        let (Some(Pending { samples, latest }), Some(source)) =
            (self.pending.take(), self.source.clone())
        else {
            return false;
        };
        self.play = None;
        self.muted = false;
        let ear = Arc::new(ear);
        let feed = Feed {
            source: source.clone(),
            ear: Arc::downgrade(&ear),
            samples,
            latest,
            commands,
            number,
            #[cfg(test)]
            in_poll: self.in_poll.take(),
        };
        #[cfg(test)]
        let cleared = self.cleared.take();
        self.work.replace(runtime, async move {
            source.clear_buffer();
            #[cfg(test)]
            if let Some(hook) = cleared {
                hook.hold();
            }
            feed.run().await;
        });
        self.play = Some(Play { number, ear });
        true
    }

    fn stop(&mut self, runtime: &tokio::runtime::Handle) {
        self.pending = None;
        self.play = None;
        self.muted = true;
        match self.source.clone() {
            Some(source) => self
                .work
                .replace(runtime, async move { source.clear_buffer() }),
            None => self.work.abort(),
        }
    }

    fn played(&mut self, number: u64) {
        if self.play.as_ref().is_some_and(|play| play.number == number) {
            self.play = None;
            self.muted = true;
        }
    }

    fn drop_spent(&mut self, now: Instant) {
        if self
            .pending
            .as_ref()
            .is_some_and(|pending| now > pending.latest)
        {
            self.pending = None;
        }
    }

    fn end_wait(&mut self) {
        self.pending = None;
        self.prepared = false;
        self.waiting_since = None;
    }

    /// The publication is gone: the next publication starts from none, and what waits for it
    /// stays.
    fn forget_track(&mut self) {
        self.track = Track::None;
        self.source = None;
        self.sid = None;
        self.play = None;
        self.work = Work::default();
        self.muted = false;
        self.mute_since = None;
    }
}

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
    listen: Option<Listening>,
    #[cfg(feature = "test-support")]
    taken: Vec<&'static str>,
    #[cfg(feature = "test-support")]
    beside: Option<Vec<TrackSource>>,
    #[cfg(feature = "test-support")]
    guards: Vec<bool>,
    #[cfg(feature = "test-support")]
    published_muted: Vec<bool>,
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
            #[cfg(feature = "test-support")]
            guards: Vec::new(),
            #[cfg(feature = "test-support")]
            published_muted: Vec::new(),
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

    fn listened(&mut self, number: u64) {
        if self
            .listen
            .as_ref()
            .is_some_and(|listening| listening.play.number == number)
        {
            self.listen = None;
        }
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

    fn sync_gains(&mut self) {
        let now = Instant::now();
        let gains: Vec<(AccountId, f32)> = self
            .received
            .keys()
            .map(|person| (*person, self.gain_of(*person, now)))
            .collect();
        for (person, gain) in gains {
            if let Some(received) = self.received.get_mut(&person) {
                received.source.set_gain(gain);
                received.gain = gain;
            }
        }
    }

    /// A play of a person started: the gate opens, and closes by itself after the length and
    /// the margin.
    fn announce(&mut self, person: AccountId, play: SoundPlayId, length: Duration) {
        let length = length.min(LONGEST_SOUND);
        if self.gates.announce(person, play, length, Instant::now()) {
            self.tell_later(length.saturating_add(GATE_MARGIN), Message::GateDue);
        }
        self.sync_gains();
    }

    fn gate_due(&mut self) {
        self.gates.expire(Instant::now());
        self.sync_gains();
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

/// The frames of a sound and the silence after it: the mix of this device starts a source
/// only once it holds three blocks, so a clip of one frame is heard too.
fn with_tail(samples: &[i16]) -> impl Iterator<Item = [i16; FRAME_SAMPLES]> + '_ {
    frames(samples).chain(std::iter::repeat_n([0i16; FRAME_SAMPLES], TAIL_FRAMES))
}

struct Feed {
    source: NativeAudioSource,
    ear: Weak<SourceHandle>,
    samples: Arc<[i16]>,
    /// No frame reaches the source or the ear after this time.
    latest: Instant,
    commands: mpsc::WeakUnboundedSender<Command>,
    number: u64,
    #[cfg(test)]
    in_poll: Option<Arc<tests::Hook>>,
}

impl Feed {
    /// Plays a sound into the own track and into the own ear, then the silence after it. The
    /// source takes the frames at their time, so the ear gets them at that time too.
    async fn run(self) {
        if Instant::now() > self.latest {
            tracing::info!("a soundboard play passed its time before its first frame");
            tell(&self.commands, Message::Played(self.number));
            return;
        }
        #[cfg(test)]
        let mut in_poll = self.in_poll.clone();
        for frame in with_tail(&self.samples) {
            if let Some(ear) = self.ear.upgrade() {
                ear.push(&stereo(&frame));
            }
            #[cfg(test)]
            if let Some(hook) = in_poll.take() {
                hook.hold();
            }
            capture(&self.source, &frame).await;
        }
        tell(&self.commands, Message::Played(self.number));
    }
}

async fn listen(
    ear: Weak<SourceHandle>,
    samples: Arc<[i16]>,
    commands: mpsc::WeakUnboundedSender<Command>,
    number: u64,
) {
    let mut tick = tokio::time::interval(Duration::from_millis(10));
    for frame in with_tail(&samples) {
        tick.tick().await;
        let Some(ear) = ear.upgrade() else {
            return;
        };
        ear.push(&stereo(&frame));
    }
    tell(&commands, Message::Listened(number));
}

fn start_listen(
    number: u64,
    ear: SourceHandle,
    samples: Arc<[i16]>,
    runtime: &tokio::runtime::Handle,
    commands: mpsc::WeakUnboundedSender<Command>,
) -> Listening {
    let ear = Arc::new(ear);
    let task = runtime.spawn(listen(Arc::downgrade(&ear), samples, commands, number));
    Listening {
        play: Play { number, ear },
        _task: Task(Some(task)),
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

    #[cfg(feature = "test-support")]
    pub fn soundboard_withdraw(&self) {
        let _ = self.commands.send(Command::Soundboard(Message::Withdraw));
    }

    #[cfg(feature = "test-support")]
    pub fn soundboard_stray(&self) {
        let _ = self.commands.send(Command::Soundboard(Message::Stray));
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
                    let own = &mut self.soundboard.own;
                    let now = Instant::now();
                    own.drop_spent(now);
                    own.track = Track::None;
                    let since = own.waiting_since.unwrap_or(now);
                    if wait_goes_on(now, since, own.prepared, own.pending.is_some()) {
                        self.publish_soundboard();
                    } else {
                        own.end_wait();
                    }
                }
            }
            Message::MuteDue(generation) => {
                if generation == self.soundboard.generation {
                    self.retry_soundboard_mute();
                }
            }
            Message::Played(number) => {
                self.soundboard.own.played(number);
                self.apply_soundboard_mute();
            }
            Message::GateDue => self.soundboard.gate_due(),
            Message::Listened(number) => self.soundboard.listened(number),
            #[cfg(feature = "test-support")]
            Message::Check(reply) => {
                let _ = reply.send(self.soundboard_check());
            }
            #[cfg(feature = "test-support")]
            Message::Withdraw => {
                if let Some(publication) = self.soundboard_publication() {
                    self.withdraw(publication);
                }
            }
            #[cfg(feature = "test-support")]
            Message::Stray => {
                if let Some(room) = &self.room {
                    let participant = room.local_participant();
                    let track = own_track(&own_source());
                    self.runtime.spawn(async move {
                        let options = TrackPublishOptions {
                            source: TrackSource::Unknown,
                            ..TrackPublishOptions::default()
                        };
                        let _ = participant
                            .publish_track(LocalTrack::Audio(track), options)
                            .await;
                    });
                }
            }
        }
    }

    fn soundboard_asked(&mut self, asked: Soundboard) {
        let board = &mut self.soundboard;
        match asked {
            Soundboard::Prepare => {
                board.own.prepared = true;
                self.publish_soundboard();
            }
            Soundboard::Play(samples, asked) => {
                board.own.pending = Some(Pending::new(samples, asked));
                self.publish_soundboard();
                self.start_soundboard_play();
            }
            Soundboard::Stop => {
                board.own.stop(&self.runtime);
                board.listen = None;
                self.apply_soundboard_mute();
            }
            Soundboard::Listen(samples) => {
                if self.joined() {
                    let board = &mut self.soundboard;
                    board.plays += 1;
                    board.listen = Some(start_listen(
                        board.plays,
                        self.mixer.add(board.volume),
                        samples,
                        &self.runtime,
                        board.commands.clone(),
                    ));
                }
            }
            Soundboard::Volume(volume) => {
                board.volume = volume_of(volume);
                let listening = board.listen.as_ref().map(|listening| &listening.play);
                for play in board.own.play.iter().chain(listening) {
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
            } => board.announce(person, play, length),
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
        let arriving = self
            .arriving
            .iter()
            .any(|track| matches!(track, Arriving::Picture(_)));
        picture_under_way(
            self.camera.as_ref().map(|_| &state.camera),
            self.controls.camera_held,
            &shares,
            publishing,
            arriving,
        )
    }

    /// Publishes the own track, once a connection holds and no picture publication is
    /// under way (ADR 0737). It stays until the connection ends.
    fn publish_soundboard(&mut self) {
        let connection = connection_now(
            self.connection(),
            self.room.as_ref().map(|room| room.connection_state()),
        );
        if publication_lost(
            self.soundboard.own.track,
            connection,
            self.soundboard_publication().is_some(),
        ) {
            tracing::info!("the soundboard track is gone and is published again");
            self.soundboard.own.forget_track();
        }
        match self.soundboard.own.track {
            Track::None => {}
            Track::Published => {
                self.soundboard.own.prepared = false;
                return;
            }
            Track::Waiting | Track::Publishing => return,
        }
        let under_way = self.picture_publication_under_way();
        #[cfg(feature = "test-support")]
        self.soundboard.guards.push(under_way);
        let step = next_step(
            connection,
            self.joined(),
            under_way,
            self.may_send(UNKNOWN_SOURCE),
        );
        match step {
            Step::Wait => {
                let own = &mut self.soundboard.own;
                own.track = Track::Waiting;
                own.waiting_since.get_or_insert_with(Instant::now);
                let generation = self.soundboard.generation;
                self.soundboard.tell_later(WAIT, Message::Due(generation));
                return;
            }
            Step::Nothing => {
                self.soundboard.own.end_wait();
                return;
            }
            Step::Publish => {}
        }
        let Some(room) = &self.room else {
            return;
        };
        let source = own_source();
        let track = own_track(&source);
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
        let own = &mut self.soundboard.own;
        own.source = Some(source);
        own.track = Track::Publishing;
        own.muted = true;
        own.prepared = false;
        let limit = publish_limit(Instant::now(), own.waiting_since.take());
        let (generation, commands) = (self.soundboard.generation, self.soundboard.commands.clone());
        self.runtime.spawn(async move {
            let publishing = participant.publish_track(LocalTrack::Audio(track), options);
            let result = match tokio::time::timeout(limit, publishing).await {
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
                #[cfg(feature = "test-support")]
                self.soundboard.published_muted.push(publication.is_muted());
                self.soundboard.own.track = Track::Published;
                self.soundboard.own.sid = Some(publication.sid());
                self.withdraw_strays(&publication.sid());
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
        board.own.drop_spent(Instant::now());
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

    /// A publication of the own track that the call library still held from before the new
    /// one is withdrawn, so that one soundboard publication stays.
    fn withdraw_strays(&self, new: &TrackSid) {
        let Some(room) = &self.room else {
            return;
        };
        let publications = room.local_participant().track_publications();
        let named = publications
            .iter()
            .map(|(sid, publication)| (sid.clone(), publication.name()));
        for sid in strays(named, new) {
            if let Some(publication) = publications.get(&sid) {
                tracing::info!(track = %sid, "a second soundboard publication is withdrawn");
                self.withdraw(publication.clone());
            }
        }
    }

    /// The own publication, found by its name: after a new connection of the call library it
    /// has another identifier. Of two, the one of the last answer.
    fn soundboard_publication(&self) -> Option<LocalTrackPublication> {
        let room = self.room.as_ref()?;
        let named: Vec<LocalTrackPublication> = room
            .local_participant()
            .track_publications()
            .into_values()
            .filter(|publication| publication.name() == TRACK_NAME)
            .collect();
        let own = self.soundboard.own.sid.as_ref();
        named
            .iter()
            .find(|publication| Some(&publication.sid()) == own)
            .or(named.first())
            .cloned()
    }

    /// Gives the own publication the intended mute state. While the publication is out of the
    /// map of the participant, as while the call library publishes it again, it tries again.
    fn apply_soundboard_mute(&mut self) {
        if !self.set_soundboard_mute() && self.soundboard.own.mute_since.is_none() {
            self.soundboard.own.mute_since = Some(Instant::now());
            let generation = self.soundboard.generation;
            self.soundboard
                .tell_later(WAIT, Message::MuteDue(generation));
        }
    }

    fn retry_soundboard_mute(&mut self) {
        let Some(since) = self.soundboard.own.mute_since else {
            return;
        };
        let settled = self.set_soundboard_mute();
        if mute_again(self.soundboard.own.track, settled, since, Instant::now()) {
            let generation = self.soundboard.generation;
            self.soundboard
                .tell_later(WAIT, Message::MuteDue(generation));
        } else {
            self.soundboard.own.mute_since = None;
        }
    }

    /// Returns whether nothing is left to apply.
    fn set_soundboard_mute(&self) -> bool {
        if self.soundboard.own.track != Track::Published {
            return true;
        }
        let muted = self.soundboard.own.muted;
        let Some(publication) = self.soundboard_publication() else {
            return false;
        };
        let before = Seen::of(&publication);
        if publication.is_muted() != muted {
            if muted {
                publication.mute();
            } else {
                publication.unmute();
            }
        }
        let after = self
            .soundboard_publication()
            .map(|publication| Seen::of(&publication));
        mute_settled(&before, after.as_ref(), muted)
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
        let gain = self.soundboard.gain_of(person, Instant::now());
        let source = Arc::new(self.mixer.add(gain));
        let stream = NativeAudioStream::new(
            track.rtc_track(),
            SAMPLE_RATE as i32,
            PLAYOUT_CHANNELS as i32,
        );
        let task = self.runtime.spawn(carry(stream, source.clone()));
        self.soundboard.received.insert(
            person,
            Received {
                sid,
                source,
                task,
                gain,
            },
        );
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
        let mut received: Vec<_> = self
            .soundboard
            .received
            .iter()
            .map(|(person, received)| (*person, received.gain))
            .collect();
        received.sort_by_key(|(person, _)| *person);
        SoundboardCheck {
            own,
            beside: self.soundboard.beside.clone(),
            received,
            taken: self.soundboard.taken.clone(),
            guards: self.soundboard.guards.clone(),
            published_muted: self.soundboard.published_muted.clone(),
            unclosed: self.soundboard.gates.unclosed(),
            listening: self.soundboard.listen.is_some(),
        }
    }
}

#[cfg(test)]
#[path = "soundboard_tests.rs"]
mod tests;
